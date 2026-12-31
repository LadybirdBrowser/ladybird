/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The core of an element: the state that names an element, whose layout is defined here, and which C++ embeds in
//! DOM::Element and reads and writes in place.
//!
//! Its fields are AK and DOM types to C++, which owns what they hold: C++ constructs, assigns and destroys every field
//! as the C++ type it sees, and Rust reads them in place. What Rust writes is the attribute list, which it allocates,
//! changes and frees, for C++ too (see attributes.rs), the id and the subtree name filter, the classes, whose
//! storage only Rust changes, for C++ too, the states of the element, its inline style and its cached language.

use super::direct_getters::Field;
use super::node_core::ElementMember;
use super::node_core::NodePointer;
use super::node_core::ShadowRootMember;
use super::prefix::CUSTOM_ELEMENT_STATE_UNDEFINED;
use super::prefix::HTML_ELEMENT_STATE_OF_NEW_ELEMENT;
use ak::SmallGeneration;
use core::alloc::Layout;
use core::cell::Cell;
use core::cell::UnsafeCell;
use core::mem::offset_of;
use core::ptr::NonNull;
use std::sync::Arc;

use hashbrown::HashTable;

use libgc_api::visitor::EdgeStores;
use libgc_api::{Trace, Visitor};

use super::qualified_name;
use super::qualified_name::QualifiedNameField;
use super::qualified_name::QualifiedNameImpl;
use super::strings::BorrowedString;
use super::strings::FlyStringField;
use super::strings::OptionalFlyStringField;
use super::strings::OptionalStringField;
use super::strings::StringField;
use super::strings::raw_strings_equal;
use super::strings::string_hash;
use super::trace::ForeignCellMember;
use super::trace::InterfaceObjectMember;
use crate::css::declaration_block::DeclarationBlock;
use crate::css::style::pipeline::Record;
use crate::stage::MainThread;

super::trace::fields_without_cells!(ClassNamesField, InstalledStyleField);

// SAFETY: The list holds the element's NamedNodeMap, where it keeps one, which this visits in place. The attributes
//         hold no cells.
unsafe impl Trace for ElementDataField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        if let Some(attribute_map) = self.attribute_map() {
            // SAFETY: The map is in the list's allocation, which the element owns, and which only adding attributes or
            //         making the map reallocates, never a finalizer or sweep callback.
            unsafe { visitor.visit_owned_member(AttributeMapSlot::of(attribute_map)) };
        }
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: The list is outside the heap, and the functions that change it dirty the element.
        unsafe { EdgeStores::assume_recorded() }
    }
}

/// The slot of an element's NamedNodeMap, see ElementDataPrefix.
#[repr(transparent)]
struct AttributeMapSlot(Cell<u32>);

impl AttributeMapSlot {
    #[inline(always)]
    fn of(field: &Cell<u32>) -> &Self {
        // SAFETY: The slot is a transparent wrapper of the field.
        unsafe { &*core::ptr::from_ref(field).cast::<Self>() }
    }
}

// SAFETY: The slot is laid out as a GC::Member<DOM::NamedNodeMap>.
unsafe impl libgc_api::MemberSlot for AttributeMapSlot {
    #[inline(always)]
    fn slot(&self) -> *const u32 {
        self.0.as_ptr()
    }

    #[inline(always)]
    fn cell_address(&self) -> Option<NonNull<core::ffi::c_void>> {
        super::trace::member_cell_address(self.0.get())
    }
}

crate::stage::main_thread_ffi_entries!(without_host);

/// A field that holds the classes of an element, laid out as C++'s DOM::ClassNames, which is what C++ sees it as: one
/// word, which is 0 where there is no class, the raw word of the class where there is one, and the address of an
/// outline list of all of them, tagged with CLASS_NAMES_OUTLINE_TAG, where there are more, or where they are those of a
/// class attribute value that is not one short class kept in place. C++ moves the field, and
/// changes it, and drops it, through the functions below, so that only Rust allocates and frees the list.
///
/// The elements whose class attribute values have the same code units all hold a reference to one list, see
/// ClassValueLists, so an element with a value that another one has gets its classes without splitting the value.
///
/// NB: This mirrors the C++ layout, which ClassNames.cpp asserts.
#[repr(transparent)]
pub struct ClassNamesField(UnsafeCell<usize>);

/// The low bits of a ClassNamesField that tell an outline list from one class. Those of the address of a list hold
/// CLASS_NAMES_OUTLINE_TAG, and those of the raw word of a class never do: a short string has AK's short string flag
/// set, and a long one is the address of its data, which is aligned to 8 bytes.
pub const CLASS_NAMES_TAG_MASK: usize = 3;
pub const CLASS_NAMES_OUTLINE_TAG: usize = 2;

const _: () = assert!(ak::SHORT_STRING_FLAG == 1 && CLASS_NAMES_OUTLINE_TAG & ak::SHORT_STRING_FLAG == 0);
const _: () = assert!(align_of::<ak::Utf16StringDataHeader>() > CLASS_NAMES_TAG_MASK);

/// The start of the outline list of the classes of an element that has more than one, whose classes follow it in its
/// allocation, as the raw words of AK::Utf16FlyStrings that each hold a reference.
///
/// NB: ClassNames.h mirrors this layout.
#[repr(C)]
struct OutlineClassNames {
    size: u32,
    /// The number of classes the list has room for.
    capacity: u32,
    /// The number of fields that hold the list, which only the main thread changes.
    reference_count: usize,
    /// The subtree name filter bits of the classes of a list of a class attribute value.
    filter_bits: u64,
    /// The raw word of a reference to the class attribute value the list has the classes of, by which
    /// ClassValueLists finds it, or 0 for a list that is of no value, which one field holds and may append to.
    value: usize,
}

const _: () = assert!(size_of::<OutlineClassNames>() == 32 && align_of::<OutlineClassNames>() <= align_of::<usize>());
const _: () = assert!(align_of::<usize>() > CLASS_NAMES_TAG_MASK);

/// The number of classes a new outline list has room for.
const OUTLINE_CLASS_NAMES_INITIAL_CAPACITY: u32 = 4;

impl OutlineClassNames {
    /// The layout of a list with room for `capacity` classes.
    #[inline(always)]
    fn layout(capacity: u32) -> Layout {
        let size = size_of::<usize>()
            .checked_mul(capacity as usize)
            .and_then(|size| size.checked_add(size_of::<Self>()))
            .expect("a class list is never that long");
        Layout::from_size_align(size, align_of::<usize>()).expect("a class list is never that long")
    }

    /// The raw word of the first class of the list `list`, after which the others follow.
    ///
    /// # Safety
    ///
    /// `list` must be a live list.
    #[inline(always)]
    unsafe fn classes(list: *mut Self) -> *mut usize {
        // SAFETY: Guaranteed by the caller. The classes follow the header, which is the size of a word.
        unsafe { list.add(1).cast::<usize>() }
    }
}

impl ClassNamesField {
    /// A field that holds no class, as DOM::ClassNames's default constructor makes it.
    #[inline(always)]
    pub(super) fn new() -> Self {
        Self(UnsafeCell::new(0))
    }

    /// The outline list that the field's word `word` stands for, if it stands for one.
    #[inline(always)]
    fn outline_list(word: usize) -> Option<*mut OutlineClassNames> {
        if word & CLASS_NAMES_TAG_MASK != CLASS_NAMES_OUTLINE_TAG {
            return None;
        }
        Some(core::ptr::with_exposed_provenance_mut(word - CLASS_NAMES_OUTLINE_TAG))
    }

    /// The classes, in order.
    #[inline(always)]
    pub fn as_slice(&self) -> &[FlyStringField] {
        // SAFETY: C++ does not write the field while Rust borrows it. An outline list holds its size, and then that
        //         many classes, and any other word but 0 is the raw word of one class, which a FlyStringField lays out
        //         as the same word.
        unsafe {
            let word = *self.0.get();
            if let Some(list) = Self::outline_list(word) {
                return ak::slice_from_raw_parts(
                    OutlineClassNames::classes(list).cast::<FlyStringField>().cast_const(),
                    (*list).size as usize,
                );
            }
            ak::slice_from_raw_parts(
                self.0.get().cast::<FlyStringField>().cast_const(),
                usize::from(word != 0),
            )
        }
    }

    /// Whether the field holds no class, as new() makes it.
    #[cfg(test)]
    fn is_new(&self) -> bool {
        // SAFETY: C++ does not write the field while Rust reads it.
        unsafe { *self.0.get() == 0 }
    }

    /// Removes every class.
    ///
    /// # Safety
    ///
    /// Nothing may borrow the classes.
    pub(super) unsafe fn clear(&self, main_thread: &mut MainThread<'_>) {
        // SAFETY: Guaranteed by the caller. The field owns a reference to its one class, or to the outline list, which
        //         owns a reference to each class it holds, and was allocated with the capacity it keeps.
        unsafe {
            let word = core::ptr::replace(self.0.get(), 0);
            // OPTIMIZATION: A field without classes holds nothing, as DOM::ClassNames's destructor takes it to, so
            //               there is nothing to release.
            if word == 0 {
                return;
            }
            let Some(list) = Self::outline_list(word) else {
                drop(ak::Utf16FlyString::from_raw_owned(word));
                return;
            };
            (*list).reference_count -= 1;
            if (*list).reference_count != 0 {
                return;
            }
            let (size, capacity, value) = ((*list).size as usize, (*list).capacity, (*list).value);
            if value != 0 {
                class_value_lists::with(main_thread, |lists| lists.remove(list));
                drop(ak::Utf16String::from_raw_owned(value));
            }
            let classes = OutlineClassNames::classes(list);
            for index in 0..size {
                drop(ak::Utf16FlyString::from_raw_owned(classes.add(index).read()));
            }
            std::alloc::dealloc(list.cast::<u8>(), OutlineClassNames::layout(capacity));
        }
    }

    /// A field with the same classes, which shares the list of a class attribute value that this one holds.
    ///
    /// # Safety
    ///
    /// Nothing may change the classes during the call.
    pub(super) unsafe fn clone_sharing_list_of_value(&self) -> Self {
        // SAFETY: Guaranteed by the caller. The lists of values are only ever shared, never changed, and only the main
        //         thread counts the references to them.
        unsafe {
            let word = *self.0.get();
            if let Some(list) = Self::outline_list(word)
                && (*list).value != 0
            {
                (*list).reference_count += 1;
                return Self(UnsafeCell::new(word));
            }
            let classes = Self::new();
            for class in self.as_slice() {
                classes.append(class.to_fly_string());
            }
            classes
        }
    }

    /// Gives the field, which holds no class, the classes of the class attribute value `value`, if a live element
    /// has a value with the same code units, and answers their subtree name filter bits.
    ///
    /// # Safety
    ///
    /// Nothing may borrow the classes.
    #[inline(always)]
    pub(super) unsafe fn share_classes_of_value(
        &self,
        main_thread: &mut MainThread<'_>,
        value: BorrowedString,
    ) -> Option<u64> {
        let list = class_value_lists::with(main_thread, |lists| lists.find(value))?;
        // SAFETY: Guaranteed by the caller. The lists hold live lists only, and the field takes a reference to this
        //         one.
        unsafe {
            debug_assert!(*self.0.get() == 0);
            (*list).reference_count += 1;
            *self.0.get() = list.expose_provenance() | CLASS_NAMES_OUTLINE_TAG;
            Some((*list).filter_bits)
        }
    }

    /// Gives the field, which holds no class, the classes `classes`, which are those of the class attribute value
    /// `value`, and have the subtree name filter bits `filter_bits`, in a list that the next elements with a value
    /// of the same code units share.
    ///
    /// # Safety
    ///
    /// Nothing may borrow the classes, and no list may be of a value with the code units of `value`.
    pub(super) unsafe fn set_classes_of_value(
        &self,
        main_thread: &mut MainThread<'_>,
        value: ak::Utf16String,
        classes: impl ExactSizeIterator<Item = ak::Utf16FlyString>,
        filter_bits: u64,
    ) {
        let size = u32::try_from(classes.len()).expect("an element has fewer than 2^31 classes");
        let layout = OutlineClassNames::layout(size);
        // SAFETY: Guaranteed by the caller. The list has room for each class, and each passes its reference to it.
        unsafe {
            debug_assert!(*self.0.get() == 0);
            let list = std::alloc::alloc(layout).cast::<OutlineClassNames>();
            if list.is_null() {
                std::alloc::handle_alloc_error(layout);
            }
            list.write(OutlineClassNames {
                size,
                capacity: size,
                reference_count: 1,
                filter_bits,
                value: value.into_raw(),
            });
            for (index, class) in classes.enumerate() {
                OutlineClassNames::classes(list).add(index).write(class.into_raw());
            }
            class_value_lists::with(main_thread, |lists| lists.insert(list));
            *self.0.get() = list.expose_provenance() | CLASS_NAMES_OUTLINE_TAG;
        }
    }

    /// Moves the classes out, which leaves none.
    ///
    /// # Safety
    ///
    /// Nothing may borrow the classes.
    pub(super) unsafe fn take(&self) -> TakenClassNames {
        // SAFETY: Guaranteed by the caller. The classes and the outline list move to the new field, which owns them
        //         from here on, and this one holds none.
        let word = unsafe { core::ptr::replace(self.0.get(), 0) };
        TakenClassNames(Self(UnsafeCell::new(word)))
    }

    /// Appends the class `class`.
    ///
    /// # Safety
    ///
    /// Nothing may borrow the classes, which must not be those of a class attribute value that has more than one.
    pub(super) unsafe fn append(&self, class: ak::Utf16FlyString) {
        // SAFETY: Guaranteed by the caller. The outline list, if there is one, is one this field allocated with the
        //         capacity it keeps, and holds `size` classes, and the class in place, if there is one, moves to the
        //         list this makes.
        unsafe {
            let word = *self.0.get();
            if word == 0 {
                *self.0.get() = class.into_raw();
                return;
            }
            if let Some(list) = Self::outline_list(word) {
                assert!((*list).value == 0 && (*list).reference_count == 1);
            }
            let list = match Self::outline_list(word) {
                Some(list) if (*list).size < (*list).capacity => list,
                Some(list) => {
                    let capacity = (*list).capacity;
                    let new_capacity = capacity.checked_mul(2).expect("an element has fewer than 2^31 classes");
                    let new_layout = OutlineClassNames::layout(new_capacity);
                    let new_list = std::alloc::realloc(
                        list.cast::<u8>(),
                        OutlineClassNames::layout(capacity),
                        new_layout.size(),
                    );
                    if new_list.is_null() {
                        std::alloc::handle_alloc_error(new_layout);
                    }
                    let new_list = new_list.cast::<OutlineClassNames>();
                    (*new_list).capacity = new_capacity;
                    new_list
                }
                None => {
                    let layout = OutlineClassNames::layout(OUTLINE_CLASS_NAMES_INITIAL_CAPACITY);
                    let new_list = std::alloc::alloc(layout).cast::<OutlineClassNames>();
                    if new_list.is_null() {
                        std::alloc::handle_alloc_error(layout);
                    }
                    new_list.write(OutlineClassNames {
                        size: 1,
                        capacity: OUTLINE_CLASS_NAMES_INITIAL_CAPACITY,
                        reference_count: 1,
                        filter_bits: 0,
                        value: 0,
                    });
                    OutlineClassNames::classes(new_list).write(word);
                    new_list
                }
            };
            let size = (*list).size;
            OutlineClassNames::classes(list)
                .add(size as usize)
                .write(class.into_raw());
            (*list).size = size + 1;
            *self.0.get() = list.expose_provenance() | CLASS_NAMES_OUTLINE_TAG;
        }
    }
}

/// Classes moved out of an element, which release() lets go of.
pub(super) struct TakenClassNames(ClassNamesField);

impl TakenClassNames {
    /// The classes, in order.
    #[inline(always)]
    pub(super) fn as_slice(&self) -> &[FlyStringField] {
        self.0.as_slice()
    }

    #[inline(always)]
    pub(super) fn release(self, main_thread: &mut MainThread<'_>) {
        // SAFETY: Nothing outside the field borrows the classes it owns.
        unsafe { self.0.clear(main_thread) }
    }
}

impl Drop for TakenClassNames {
    fn drop(&mut self) {
        // NB: Letting go of a list of a class attribute value takes the main thread, which only release() has.
        debug_assert!(self.0.as_slice().is_empty(), "taken classes must be released");
    }
}

/// The lists of the classes of the class attribute values that live elements have, by the code units of the value.
/// A list is in here from when the first element gets its value until the last one that holds it lets go of it.
struct ClassValueLists(HashTable<NonNull<OutlineClassNames>>);

impl ClassValueLists {
    const fn new() -> Self {
        Self(HashTable::new())
    }

    /// The hash of the value of the list `list`.
    #[inline(always)]
    fn hash_of(list: NonNull<OutlineClassNames>) -> u64 {
        // SAFETY: The lists hold live lists only, each of which holds a reference to its value.
        unsafe { Self::hash_of_value(list.as_ref().value) }
    }

    /// The hash of the value whose raw word is `raw`, with AK's hash of it spread over the bits the table reads.
    ///
    /// # Safety
    ///
    /// `raw` must be the raw word of a live string.
    #[inline(always)]
    unsafe fn hash_of_value(raw: usize) -> u64 {
        // SAFETY: Guaranteed by the caller.
        u64::from(unsafe { string_hash(raw) }).wrapping_mul(0x9E37_79B9_7F4A_7C15)
    }

    /// The list of the value with the code units of `value`.
    #[inline(always)]
    fn find(&self, value: BorrowedString) -> Option<*mut OutlineClassNames> {
        let raw = value.raw();
        // SAFETY: The caller borrows `value` for the call, and each list holds a reference to its value.
        let hash = unsafe { Self::hash_of_value(raw) };
        self.0
            // SAFETY: Each list holds a reference to its value, and the caller borrows `value` for the call.
            .find(hash, |list| unsafe { raw_strings_equal(list.as_ref().value, raw) })
            .map(|list| list.as_ptr())
    }

    fn insert(&mut self, list: *mut OutlineClassNames) {
        let list = NonNull::new(list).expect("a list is never null");
        self.0
            .insert_unique(Self::hash_of(list), list, |list| Self::hash_of(*list));
    }

    fn remove(&mut self, list: *mut OutlineClassNames) {
        let list = NonNull::new(list).expect("a list is never null");
        if let Ok(entry) = self.0.find_entry(Self::hash_of(list), |entry| *entry == list) {
            entry.remove();
        }
    }
}

#[cfg(not(test))]
mod class_value_lists {
    use core::cell::UnsafeCell;

    use super::ClassValueLists;
    use crate::stage::MainThread;

    #[repr(transparent)]
    struct LiveClassValueLists(UnsafeCell<ClassValueLists>);

    // SAFETY: Only the main thread reads or writes the lists, which every access proves with its token.
    unsafe impl Sync for LiveClassValueLists {}

    static CLASS_VALUE_LISTS: LiveClassValueLists = LiveClassValueLists(UnsafeCell::new(ClassValueLists::new()));

    #[inline(always)]
    pub(super) fn with<R>(_main_thread: &mut MainThread<'_>, f: impl FnOnce(&mut ClassValueLists) -> R) -> R {
        // SAFETY: Only the main thread reaches the lists, see LiveClassValueLists, and nothing else borrows them
        //         across `f`, which calls into no one who could.
        f(unsafe { &mut *CLASS_VALUE_LISTS.0.get() })
    }
}

// NB: Unit tests run on many threads, each of which stands in for the main thread of its own DOM.
#[cfg(test)]
mod class_value_lists {
    use core::cell::RefCell;

    use super::ClassValueLists;
    use crate::stage::MainThread;

    std::thread_local! {
        static CLASS_VALUE_LISTS: RefCell<ClassValueLists> = const { RefCell::new(ClassValueLists::new()) };
    }

    pub(super) fn with<R>(_main_thread: &mut MainThread<'_>, f: impl FnOnce(&mut ClassValueLists) -> R) -> R {
        CLASS_VALUE_LISTS.with_borrow_mut(f)
    }
}

/// Appends the class `class`, whose reference passes to the call, to the classes `classes`.
///
/// # Safety
///
/// `classes` must be a live DOM::ClassNames that nothing borrows the classes of, and `class` the raw word of a
/// reference to an AK::Utf16FlyString.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_class_names_append(classes: &ClassNamesField, class: usize) {
    // SAFETY: Guaranteed by the caller.
    unsafe { classes.append(ak::Utf16FlyString::from_raw_owned(class)) }
}

/// Removes every class from the classes `classes`, which frees their storage.
///
/// # Safety
///
/// `classes` must be a live DOM::ClassNames that nothing borrows the classes of, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_class_names_clear(classes: &ClassNamesField) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    unsafe { classes.clear(&mut main_thread) }
}

const _: () = assert!(size_of::<ClassNamesField>() == 8 && align_of::<ClassNamesField>() == 8);

/// An attribute of an element, laid out as C++'s DOM::ElementData::Attribute, which only Rust constructs, changes and
/// destroys, in the list that holds it.
/// https://dom.spec.whatwg.org/#concept-attribute
///
/// NB: This mirrors the C++ layout, which ElementData.cpp asserts.
#[repr(C)]
pub struct Attribute {
    name: QualifiedNameField,
    value: StringField,
}

impl Attribute {
    #[inline(always)]
    pub fn name(&self) -> &QualifiedNameField {
        &self.name
    }

    /// https://dom.spec.whatwg.org/#concept-attribute-value
    #[inline(always)]
    pub fn value(&self) -> &StringField {
        &self.value
    }
}

const _: () = assert!(size_of::<Attribute>() == 16 && align_of::<Attribute>() == 8);
const _: () = assert!(offset_of!(Attribute, name) == 0);
const _: () = assert!(offset_of!(Attribute, value) == 8);

/// The start of an element's data: what the element has from its attributes. The attributes follow the header in its
/// allocation.
///
/// OPTIMIZATION: The header holds what the element keeps of its id attribute, its class attribute and its style
///               attribute. An element that never had an attribute has none of them, and so has no field for them,
///               and elements with the same attributes can share all of it, see SharedElementData.
///
/// NB: ElementData.cpp asserts the same layout.
#[repr(C)]
struct ElementDataHeader {
    size: UnsafeCell<u32>,
    /// The number of attributes the list has room for, with ELEMENT_DATA_HAS_ATTRIBUTE_MAP set where an
    /// [`ElementDataPrefix`] comes before the header.
    capacity: UnsafeCell<u32>,
    /// The number of elements, and of [`SharedElementData`]s, that hold the list. A list that more than one holds is
    /// never written: an element that changes what its list holds first takes a copy of its own, see make_unique().
    /// Only the main thread counts.
    reference_count: Cell<u32>,
    /// Whether `inline_declarations` are the block that every element of the document whose style attribute has the
    /// value the list holds gets from it, which an element that adopts the list then takes as its own, see
    /// element::attribute_change_steps().
    inline_declarations_are_shareable: Cell<bool>,
    /// Whether another element adopted the list while it held `inline_declarations`. Each of them can have handed the
    /// block to the style engine, which can share the block's state with it, so the block is never changed in place,
    /// see take_inline_declarations().
    inline_declarations_were_adopted: Cell<bool>,
    /// The union of the local name facts of the attributes this list has held.
    /// A clear bit rules out the attribute even after removals.
    attribute_name_facts: Cell<u16>,
    /// The value of the element's id attribute, or none where it has none or an empty one.
    id: OptionalFlyStringField,
    /// The tokens of the element's class attribute.
    classes: ClassNamesField,
    /// The declarations of the element's style attribute, which the list owns until the CSSOM object of the element's
    /// inline style takes them over, or null. Only the main thread reads, writes or drops the block, whose state only
    /// one thread may touch.
    inline_declarations: Cell<*mut DeclarationBlock>,
}

const _: () = assert!(size_of::<ElementDataHeader>() == 40 && align_of::<ElementDataHeader>() == 8);
const _: () = assert!(offset_of!(ElementDataHeader, size) == 0);
const _: () = assert!(offset_of!(ElementDataHeader, capacity) == 4);
const _: () = assert!(offset_of!(ElementDataHeader, reference_count) == 8);
const _: () = assert!(offset_of!(ElementDataHeader, inline_declarations_are_shareable) == 12);
const _: () = assert!(offset_of!(ElementDataHeader, inline_declarations_were_adopted) == 13);
const _: () = assert!(offset_of!(ElementDataHeader, attribute_name_facts) == 14);
const _: () = assert!(offset_of!(ElementDataHeader, id) == 16);
const _: () = assert!(offset_of!(ElementDataHeader, classes) == 24);
const _: () = assert!(offset_of!(ElementDataHeader, inline_declarations) == 32);

/// The bit of an attribute list's capacity that says an [`ElementDataPrefix`] comes before its header.
pub const ELEMENT_DATA_HAS_ATTRIBUTE_MAP: u32 = 1 << 31;

/// The size of an [`ElementDataPrefix`], which comes this many bytes before the header of a list that has one.
pub const ELEMENT_DATA_PREFIX_SIZE: usize = 8;

/// What comes before the header of the attribute list of an element that script asked for the NamedNodeMap of: the
/// element's map, which the element visits in place as it visits its edges. Elements that never had one, which is
/// nearly all of them, keep no field for it.
#[repr(C)]
struct ElementDataPrefix {
    /// The element's NamedNodeMap, laid out as a GC::Member<DOM::NamedNodeMap>.
    attribute_map: Cell<u32>,
    _padding: u32,
}

const _: () = assert!(size_of::<ElementDataPrefix>() == ELEMENT_DATA_PREFIX_SIZE);
const _: () = assert!(offset_of!(ElementDataPrefix, attribute_map) == 0);

/// A field that holds the attributes of an element, laid out as C++'s DOM::ElementData, which is what C++ sees it as:
/// a pointer to the list's header, in an allocation Rust makes, grows and frees, or null for an element that never had
/// an attribute. C++ only reads the list.
#[repr(transparent)]
pub struct ElementDataField(UnsafeCell<*mut ElementDataHeader>);

impl ElementDataField {
    /// A field that holds no list, as DOM::ElementData's default constructor makes it.
    #[inline(always)]
    pub(super) fn new() -> Self {
        Self(UnsafeCell::new(core::ptr::null_mut()))
    }

    /// Has the next minor collection visit the element, as every function that changes the memory of the list does.
    #[inline(always)]
    fn record_change(&self) {
        // SAFETY: An element that holds the field is live, and only this thread uses it.
        unsafe { libgc_api::member::remember(self) };
    }

    /// The attributes, in order.
    #[inline(always)]
    pub fn as_slice(&self) -> &[Attribute] {
        // SAFETY: Nothing writes the list while Rust borrows it. The size counts the attributes that follow the list's
        //         header.
        unsafe {
            let list = *self.0.get();
            if list.is_null() {
                return &[];
            }
            ak::slice_from_raw_parts(list.add(1).cast::<Attribute>(), *(*list).size.get() as usize)
        }
    }

    /// Even an empty list can have storage, for instance for the element's NamedNodeMap.
    #[inline(always)]
    pub(super) fn has_allocation(&self) -> bool {
        !self.header().is_null()
    }

    #[inline(always)]
    fn header(&self) -> *mut ElementDataHeader {
        // SAFETY: Nothing writes the field while Rust reads it.
        unsafe { *self.0.get() }
    }

    /// The header of a list that only this element holds, which this allocates for an element that never had an
    /// attribute.
    #[inline(always)]
    fn ensure_header(&self) -> *mut ElementDataHeader {
        if self.header().is_null() || self.is_shared() {
            self.reallocate(self.as_slice().len(), false);
        }
        self.header()
    }

    #[inline(always)]
    pub(super) fn attribute_name_facts(&self) -> u16 {
        let list = self.header();
        if list.is_null() {
            return 0;
        }
        // SAFETY: The list is live.
        unsafe { (*list).attribute_name_facts.get() }
    }

    /// Whether more than this element holds the list.
    #[inline(always)]
    pub(super) fn is_shared(&self) -> bool {
        let list = self.header();
        // SAFETY: The list is live.
        !list.is_null() && unsafe { (*list).reference_count.get() } > 1
    }

    /// Leaves the element with a list that only it holds, which every change to what the list holds starts with.
    #[inline(always)]
    fn make_unique(&self) {
        if self.is_shared() {
            self.reallocate(self.as_slice().len(), false);
        }
    }

    /// Initializes a private copy for this element and gives up its reference to the shared list.
    ///
    /// # Safety
    ///
    /// The old list must be shared, and `new_list` must point to a fresh header with room after it for the old
    /// list's attributes. `capacity_word` describes its capacity and whether a prefix comes before it.
    unsafe fn copy_shared_data(&self, new_list: *mut ElementDataHeader, capacity_word: u32) {
        let old_list = self.header();
        let attributes = self.as_slice();
        // SAFETY: Guaranteed by the caller. The copy takes references of its own to the ID, the classes, and the
        //         name and value of each attribute. Only the main thread counts references to a name or list.
        unsafe {
            let classes = (*old_list).classes.clone_sharing_list_of_value();
            // NB: The copy gets a block of its own, which starts from the same declarations and changes apart from the
            //     block the others keep. The copy is about to change, so it is no list for another element to adopt.
            let inline_declarations = match (*old_list).inline_declarations.get().as_ref() {
                Some(block) => Box::into_raw(Box::new(DeclarationBlock::new(block.data()))),
                None => core::ptr::null_mut(),
            };
            new_list.write(ElementDataHeader {
                size: UnsafeCell::new(attributes.len() as u32),
                capacity: UnsafeCell::new(capacity_word),
                reference_count: Cell::new(1),
                inline_declarations_are_shareable: Cell::new(false),
                inline_declarations_were_adopted: Cell::new(false),
                attribute_name_facts: Cell::new((*old_list).attribute_name_facts.get()),
                id: OptionalFlyStringField::from_owned((*old_list).id.get().map(FlyStringField::to_fly_string)),
                classes,
                inline_declarations: Cell::new(inline_declarations),
            });
            for (index, attribute) in attributes.iter().enumerate() {
                let name = core::ptr::from_ref(attribute)
                    .cast::<NonNull<QualifiedNameImpl>>()
                    .read();
                name.as_ref().add_reference();
                let new_attribute = new_list.add(1).cast::<Attribute>().add(index);
                new_attribute.cast::<NonNull<QualifiedNameImpl>>().write(name);
                new_attribute
                    .cast::<usize>()
                    .add(1)
                    .write(attribute.value.to_utf16_string().into_raw());
            }
            let count = &(*old_list).reference_count;
            count.set(count.get() - 1);
        }
    }

    /// A reference to the element's list for another element to adopt, or none where the list cannot be shared: an
    /// element without a list has none to share, and a list with the element's NamedNodeMap belongs to that element.
    pub(super) fn share(&self) -> Option<SharedElementData> {
        let list = NonNull::new(self.header())?;
        if self.has_prefix() {
            return None;
        }
        // SAFETY: The list is live, and only the main thread counts.
        unsafe {
            let count = &(*list.as_ptr()).reference_count;
            count.set(count.get().checked_add(1).expect("a list has fewer holders"));
        }
        Some(SharedElementData(list))
    }

    /// Makes the list `shared` holds the list of the element, which has none.
    pub(super) fn adopt(&self, shared: &SharedElementData) {
        self.record_change();
        assert!(self.header().is_null());
        // SAFETY: `shared` keeps the list live, only the main thread counts, and nothing reads the field as it is
        //         written.
        unsafe {
            let list = shared.0.as_ptr();
            let count = &(*list).reference_count;
            count.set(count.get().checked_add(1).expect("a list has fewer holders"));
            if !(*list).inline_declarations.get().is_null() {
                (*list).inline_declarations_were_adopted.set(true);
            }
            *self.0.get() = list;
        }
    }

    /// Adopts a shared list on an element with no list or a shared one.
    ///
    /// # Safety
    ///
    /// Nothing may borrow the old attributes or declarations through this element.
    pub(super) unsafe fn replace_shared(&self, main_thread: &mut MainThread<'_>, shared: &SharedElementData) {
        debug_assert!(!self.has_allocation() || self.is_shared());
        // SAFETY: Guaranteed by the caller. Other holders keep any old list alive.
        unsafe { self.destroy(main_thread) };
        self.adopt(shared);
    }

    /// The element's ID, which the list keeps, see ElementDataHeader.
    /// https://dom.spec.whatwg.org/#concept-id
    #[inline(always)]
    pub(super) fn id(&self) -> Option<&FlyStringField> {
        let list = self.header();
        if list.is_null() {
            return None;
        }
        // SAFETY: The list is live, and nothing writes the ID while Rust borrows it.
        unsafe { (*list).id.get() }
    }

    /// The element's classes, which the list keeps, see ElementDataHeader.
    /// https://dom.spec.whatwg.org/#concept-class
    #[inline(always)]
    pub(super) fn classes(&self) -> &[FlyStringField] {
        let list = self.header();
        if list.is_null() {
            return &[];
        }
        // SAFETY: The list is live, and nothing writes the classes while Rust borrows them.
        unsafe { (*list).classes.as_slice() }
    }

    /// The field of the element's ID, for the attribute change steps to write. Appending an attribute moves it.
    #[inline(always)]
    pub(super) fn id_field(&self) -> &OptionalFlyStringField {
        // SAFETY: The header is that of a list only this element holds, live until the list grows or the element dies.
        unsafe { &(*self.ensure_header()).id }
    }

    /// The field of the element's classes, for the attribute change steps to write. Appending an attribute moves it.
    #[inline(always)]
    pub(super) fn class_names(&self) -> &ClassNamesField {
        // SAFETY: The header is live until the list grows or the element dies.
        unsafe { &(*self.ensure_header()).classes }
    }

    /// The declarations of the element's style attribute, which the list keeps, see ElementDataHeader, or none.
    #[inline(always)]
    pub(super) fn inline_declarations(&self) -> Option<NonNull<DeclarationBlock>> {
        let list = self.header();
        if list.is_null() {
            return None;
        }
        // SAFETY: The list is live.
        NonNull::new(unsafe { (*list).inline_declarations.get() })
    }

    /// See ElementDataHeader::inline_declarations_are_shareable.
    #[inline(always)]
    pub(super) fn inline_declarations_are_shareable(&self) -> bool {
        let list = self.header();
        // SAFETY: The list is live.
        !list.is_null() && unsafe { (*list).inline_declarations_are_shareable.get() }
    }

    /// Makes `declarations`, a block whose ownership passes to the list, or null, the declarations of the element's
    /// style attribute, and drops those it had. `are_shareable` says whether every element of the document whose style
    /// attribute has the value the list holds gets the same block from it, see ElementDataHeader.
    ///
    /// # Safety
    ///
    /// `declarations` must be null or a block that Box::into_raw() made, which nothing else owns, and nothing may
    /// borrow the declarations the list had. The call must be made on the main thread.
    pub(super) unsafe fn set_inline_declarations(&self, declarations: *mut DeclarationBlock, are_shareable: bool) {
        self.record_change();
        if declarations.is_null() && self.inline_declarations().is_none() {
            return;
        }
        let list = self.ensure_header();
        // SAFETY: The header is that of a list only this element holds, which owns its declarations, and the rest is
        //         guaranteed by the caller.
        unsafe {
            (*list)
                .inline_declarations_are_shareable
                .set(are_shareable && !declarations.is_null());
            (*list).inline_declarations_were_adopted.set(false);
            let old_declarations = (*list).inline_declarations.replace(declarations);
            if !old_declarations.is_null() {
                drop(Box::from_raw(old_declarations));
            }
        }
    }

    /// The header of a list that only this element holds, whose declarations, which it has, no other element ever
    /// held: a block that other elements held too is replaced with a block of the element's own, which starts from the
    /// same declarations, so that a change to it reaches no other element.
    fn ensure_own_inline_declarations(&self) -> *mut ElementDataHeader {
        let list = self.ensure_header();
        // SAFETY: The header is that of a list only this element holds, which owns its declarations, which it has.
        unsafe {
            if (*list).inline_declarations_were_adopted.replace(false) {
                let old_declarations = Box::from_raw((*list).inline_declarations.get());
                let declarations = Box::into_raw(Box::new(DeclarationBlock::new(old_declarations.data())));
                (*list).inline_declarations.set(declarations);
            }
        }
        list
    }

    /// Takes the declarations of the element's style attribute out of the list, and gives them back, whose ownership
    /// passes to the caller, or null where it has none. Where others hold the list too, or held it with them, the
    /// element first takes a block of its own, which starts from the same declarations, so that the others keep theirs.
    pub(super) fn take_inline_declarations(&self) -> *mut DeclarationBlock {
        self.record_change();
        if self.inline_declarations().is_none() {
            return core::ptr::null_mut();
        }
        let list = self.ensure_own_inline_declarations();
        // SAFETY: The header is that of a list only this element holds, whose declarations pass to the caller.
        unsafe {
            (*list).inline_declarations_are_shareable.set(false);
            (*list).inline_declarations.replace(core::ptr::null_mut())
        }
    }

    /// Replaces what the declarations of the element's style attribute hold with what `source` holds, in place, where
    /// the element has declarations. Where others hold the list too, or held it with them, the element first takes a
    /// block of its own.
    ///
    /// # Safety
    ///
    /// Nothing may borrow the element's declarations, `source` must be no block of the element's list, and the call
    /// must be made on the main thread.
    pub(super) unsafe fn replace_inline_declarations(&self, source: &DeclarationBlock) {
        self.record_change();
        if self.inline_declarations().is_none() {
            return;
        }
        let list = self.ensure_own_inline_declarations();
        // SAFETY: The header is that of a list only this element holds, which owns its declarations, and the rest is
        //         guaranteed by the caller.
        unsafe {
            (*list).inline_declarations_are_shareable.set(false);
            (*(*list).inline_declarations.get()).replace(source);
        }
    }

    /// The size of the memory outside the heap that the list holds, as DOM::Element::external_memory_size() measures
    /// it: the list's allocation, and the storage of each attribute's value.
    ///
    /// NB: C++ measures the declarations of a style attribute, on the main thread, see
    ///     ElementPrefix::has_cxx_external_memory(), so this never measures a list that has them.
    pub(super) fn external_memory_size(&self) -> usize {
        if self.header().is_null() {
            return 0;
        }
        let allocation_size = if self.has_prefix() { ELEMENT_DATA_PREFIX_SIZE } else { 0 }
            + size_of::<ElementDataHeader>()
            + self.capacity() * size_of::<Attribute>();
        let size = self.as_slice().iter().fold(allocation_size, |size, attribute| {
            size.saturating_add(attribute.value.external_memory_size())
        });
        // NB: Each holder of a list answers for its share of it. An element that starts or stops sharing the list does
        //     not dirty the others, so the collector may count their old shares until it visits them again.
        // SAFETY: The list is live.
        size / unsafe { (*self.header()).reference_count.get() } as usize
    }

    /// The number of attributes the list has room for.
    #[inline(always)]
    fn capacity(&self) -> usize {
        let list = self.header();
        if list.is_null() {
            return 0;
        }
        // SAFETY: The list is live.
        (unsafe { *(*list).capacity.get() } & !ELEMENT_DATA_HAS_ATTRIBUTE_MAP) as usize
    }

    /// Whether an ElementDataPrefix comes before the list's header.
    #[inline(always)]
    fn has_prefix(&self) -> bool {
        let list = self.header();
        // SAFETY: The list is live.
        !list.is_null() && unsafe { *(*list).capacity.get() } & ELEMENT_DATA_HAS_ATTRIBUTE_MAP != 0
    }

    /// The layout of a list with room for `capacity` attributes, with a prefix where `has_prefix` says so, and the
    /// offset of its header in it.
    #[inline(always)]
    fn layout(capacity: usize, has_prefix: bool) -> (Layout, usize) {
        let prefix_size = if has_prefix { ELEMENT_DATA_PREFIX_SIZE } else { 0 };
        let size = size_of::<Attribute>()
            .checked_mul(capacity)
            .and_then(|size| size.checked_add(prefix_size + size_of::<ElementDataHeader>()))
            .expect("an attribute list is never that long");
        (
            Layout::from_size_align(size, align_of::<Attribute>()).expect("an attribute list is never that long"),
            prefix_size,
        )
    }

    /// Moves or copies the list into an allocation with room for `capacity` attributes, at least as many as it holds, with a
    /// prefix where `has_prefix` says so, which keeps the element's map where the list had one.
    #[inline(never)]
    fn reallocate(&self, capacity: usize, has_prefix: bool) {
        self.record_change();
        let old_list = self.header();
        let size = self.as_slice().len();
        assert!(capacity >= size);
        let capacity_u32 = u32::try_from(capacity)
            .ok()
            .filter(|&capacity| capacity & ELEMENT_DATA_HAS_ATTRIBUTE_MAP == 0)
            .expect("an element has fewer than 2^31 attributes");
        let old_has_prefix = self.has_prefix();
        let (new_layout, new_header_offset) = Self::layout(capacity, has_prefix);
        // SAFETY: The layout is not zero-sized.
        let allocation = unsafe { std::alloc::alloc(new_layout) };
        if allocation.is_null() {
            std::alloc::handle_alloc_error(new_layout);
        }
        let capacity_word = if has_prefix {
            capacity_u32 | ELEMENT_DATA_HAS_ATTRIBUTE_MAP
        } else {
            capacity_u32
        };
        // SAFETY: The allocation holds the prefix where requested, the header and at least `size` attributes.
        //         For a shared list copy_shared_data takes new references. Otherwise the entire list moves
        //         with its bytes, so we free the old allocation without dropping its contents.
        unsafe {
            let new_list = allocation.add(new_header_offset).cast::<ElementDataHeader>();
            if has_prefix && !old_has_prefix {
                allocation.cast::<ElementDataPrefix>().write(ElementDataPrefix {
                    attribute_map: Cell::new(0),
                    _padding: 0,
                });
            }
            if old_list.is_null() {
                new_list.write(ElementDataHeader {
                    size: UnsafeCell::new(0),
                    capacity: UnsafeCell::new(capacity_word),
                    reference_count: Cell::new(1),
                    inline_declarations_are_shareable: Cell::new(false),
                    inline_declarations_were_adopted: Cell::new(false),
                    attribute_name_facts: Cell::new(0),
                    id: OptionalFlyStringField::from_owned(None),
                    classes: ClassNamesField::new(),
                    inline_declarations: Cell::new(core::ptr::null_mut()),
                });
            } else if self.is_shared() {
                // A shared list has no prefix. Take a private copy directly into the requested allocation.
                self.copy_shared_data(new_list, capacity_word);
            } else {
                // Move the entire list, including its map if it already had one.
                let prefix_size = if old_has_prefix {
                    assert!(has_prefix, "a list keeps the element's map");
                    ELEMENT_DATA_PREFIX_SIZE
                } else {
                    0
                };
                core::ptr::copy_nonoverlapping(
                    old_list.cast::<u8>().sub(prefix_size),
                    new_list.cast::<u8>().sub(prefix_size),
                    prefix_size + size_of::<ElementDataHeader>() + size_of_val(self.as_slice()),
                );
                *(*new_list).capacity.get() = capacity_word;
                Self::deallocate(old_list, self.capacity(), old_has_prefix);
            }
            *self.0.get() = new_list;
        }
    }

    /// Frees the allocation of the list whose header is `list`, which has room for `capacity` attributes and a prefix
    /// where `has_prefix` says so, and whose attributes have moved out or been dropped.
    ///
    /// # Safety
    ///
    /// `list` must be a list this field allocated with that capacity and prefix, which is not read again.
    unsafe fn deallocate(list: *mut ElementDataHeader, capacity: usize, has_prefix: bool) {
        let (layout, header_offset) = Self::layout(capacity, has_prefix);
        // SAFETY: Guaranteed by the caller.
        unsafe { std::alloc::dealloc(list.cast::<u8>().sub(header_offset), layout) };
    }

    /// Stores `value` as the value of the attribute at `index`, and gives back the value it had, whose reference passes
    /// to the caller.
    ///
    /// # Safety
    ///
    /// Nothing may borrow the attribute's value.
    #[inline(always)]
    pub(super) unsafe fn replace_value(&self, index: usize, value: ak::Utf16String) -> ak::Utf16String {
        self.record_change();
        self.make_unique();
        // SAFETY: Guaranteed by the caller, and the attribute at `index` is in the list, which as_slice() checks.
        unsafe { self.as_slice()[index].value.replace(value) }
    }

    /// Makes room in the list for `count` more attributes than it holds.
    pub(super) fn reserve(&self, count: usize) {
        if count == 0 {
            return;
        }
        let needed = self.as_slice().len() + count;
        if needed <= self.capacity() && !self.is_shared() {
            return;
        }
        self.reallocate(needed, self.has_prefix());
    }

    /// Appends an attribute named `name` whose value is `value`, whose references pass to the list.
    ///
    /// # Safety
    ///
    /// Nothing may borrow an attribute of the list.
    #[inline(always)]
    pub(super) unsafe fn append(&self, name: NonNull<QualifiedNameImpl>, value: ak::Utf16String) {
        self.record_change();
        let size = self.as_slice().len();
        if size == self.capacity() || self.is_shared() {
            self.grow(size);
        }
        let list = self.header();
        // SAFETY: Guaranteed by the caller. The list has room for one more attribute, a qualified name and a string,
        //         each a word that holds a reference, which moves into the slot after the last attribute.
        unsafe {
            let facts = &(*list).attribute_name_facts;
            facts.set(facts.get() | name.as_ref().local_name_facts());
            let attribute = list.add(1).cast::<Attribute>().add(size);
            attribute.cast::<NonNull<QualifiedNameImpl>>().write(name);
            attribute.cast::<usize>().add(1).write(value.into_raw());
            *(*list).size.get() += 1;
        }
    }

    /// Appends the attributes `attributes`, each a name and a value whose references pass to the list, which gets room
    /// for all of them at once.
    ///
    /// # Safety
    ///
    /// Nothing may borrow an attribute of the list, nor may `attributes` use the list.
    pub(super) unsafe fn extend(
        &self,
        attributes: impl ExactSizeIterator<Item = (NonNull<QualifiedNameImpl>, ak::Utf16String)>,
    ) {
        let count = attributes.len();
        if count == 0 {
            return;
        }
        self.reserve(count);
        self.record_change();
        let list = self.header();
        // SAFETY: Guaranteed by the caller. The list has room for `count` more attributes, each written as append()
        //         writes one.
        unsafe {
            let mut facts = (*list).attribute_name_facts.get();
            let mut size = *(*list).size.get();
            for (name, value) in attributes.take(count) {
                facts |= name.as_ref().local_name_facts();
                let attribute = list.add(1).cast::<Attribute>().add(size as usize);
                attribute.cast::<NonNull<QualifiedNameImpl>>().write(name);
                attribute.cast::<usize>().add(1).write(value.into_raw());
                size += 1;
            }
            (*list).attribute_name_facts.set(facts);
            *(*list).size.get() = size;
        }
    }

    /// Grow a full list or take a private copy of a shared one. Make room for one attribute on an element that
    /// has never had any, and twice the number we hold after that.
    #[inline(never)]
    fn grow(&self, size: usize) {
        let new_capacity = if self.header().is_null() {
            1
        } else {
            Self::grown_capacity(size)
        };
        self.reallocate(new_capacity, self.has_prefix());
    }

    /// The room that grow() makes for a list with room for `capacity` attributes.
    // NB: A list with room for 1, 2 and 4 attributes takes 56, 72 and 104 bytes, each in an allocation size class of
    //     its own, so an element that script gives two attributes keeps room for two rather than four. Parsers make
    //     room for all the attributes of a tag at once.
    #[inline(always)]
    fn grown_capacity(capacity: usize) -> usize {
        (capacity * 2).max(2)
    }

    /// Takes the attribute at `index` out of the list, moving the attributes after it down by one, and gives back its
    /// name and value, whose references pass to the caller.
    ///
    /// # Safety
    ///
    /// Nothing may borrow an attribute of the list.
    pub(super) unsafe fn take(&self, index: usize) -> (NonNull<QualifiedNameImpl>, ak::Utf16String) {
        self.record_change();
        self.make_unique();
        let list = self.header();
        assert!(index < self.as_slice().len());
        // SAFETY: Guaranteed by the caller: nothing borrows the list, whose size counts the attributes that follow its
        //         header. An attribute is a qualified name and a string, each a word that holds a reference, which
        //         moves with the word.
        unsafe {
            let size = (*list).size.get();
            let count = *size as usize;
            let attribute = list.add(1).cast::<Attribute>().add(index);
            let name = attribute.cast::<NonNull<QualifiedNameImpl>>().read();
            let value = attribute.cast::<usize>().add(1).read();
            core::ptr::copy(attribute.add(1), attribute, count - index - 1);
            *size -= 1;
            (name, ak::Utf16String::from_raw_owned(value))
        }
    }

    /// Replaces the attribute at `index` with one named `name` whose value is `value`, whose references pass to the
    /// list, and gives back the name and value of the attribute it replaces, whose references pass to the caller.
    ///
    /// # Safety
    ///
    /// Nothing may borrow an attribute of the list.
    pub(super) unsafe fn replace(
        &self,
        index: usize,
        name: NonNull<QualifiedNameImpl>,
        value: ak::Utf16String,
    ) -> (NonNull<QualifiedNameImpl>, ak::Utf16String) {
        self.record_change();
        self.make_unique();
        let list = self.header();
        assert!(index < self.as_slice().len());
        // SAFETY: As for take(), and the attribute at `index` takes over the references of `name` and `value`.
        unsafe {
            let attribute = list.add(1).cast::<Attribute>().add(index);
            let facts = &(*list).attribute_name_facts;
            facts.set(facts.get() | name.as_ref().local_name_facts());
            let old_name = attribute.cast::<NonNull<QualifiedNameImpl>>().replace(name);
            let old_value = attribute.cast::<usize>().add(1).replace(value.into_raw());
            (old_name, ak::Utf16String::from_raw_owned(old_value))
        }
    }

    /// The element's NamedNodeMap, laid out as a GC::Member, where the list keeps one, see ElementDataPrefix.
    #[inline(always)]
    pub(super) fn attribute_map(&self) -> Option<&Cell<u32>> {
        if !self.has_prefix() {
            return None;
        }
        // SAFETY: A list with a prefix keeps it just before its header, in its allocation.
        Some(unsafe {
            &(*self
                .header()
                .byte_sub(ELEMENT_DATA_PREFIX_SIZE)
                .cast::<ElementDataPrefix>())
            .attribute_map
        })
    }

    /// Gives the list a field for the element's NamedNodeMap, see ElementDataPrefix, and gives it back.
    /// Whoever stores a map in it must not collect garbage before that.
    pub(super) fn ensure_attribute_map(&self) -> &Cell<u32> {
        self.record_change();
        if !self.has_prefix() {
            let capacity = if self.is_shared() {
                self.as_slice().len()
            } else {
                self.capacity()
            };
            self.reallocate(capacity, true);
        }
        self.attribute_map().expect("the list has a prefix")
    }

    /// Drops every attribute, the ID, the classes and the declarations, and frees the list, which leaves the field
    /// null.
    ///
    /// # Safety
    ///
    /// Nothing may borrow an attribute of the list, or its declarations.
    unsafe fn destroy(&self, main_thread: &mut MainThread<'_>) {
        let list = self.header();
        if list.is_null() {
            return;
        }
        // NB: A list that others hold too lives on with them.
        if self.is_shared() {
            // SAFETY: The list is live, only the main thread counts, and the field is not read as it is written.
            unsafe {
                let count = &(*list).reference_count;
                count.set(count.get() - 1);
                *self.0.get() = core::ptr::null_mut();
            }
            return;
        }
        let (capacity, has_prefix) = (self.capacity(), self.has_prefix());
        // SAFETY: Guaranteed by the caller. The list holds a reference to the name and value of each of its attributes,
        //         and is not read again once the field is null.
        unsafe {
            let size = *(*list).size.get() as usize;
            let attributes = list.add(1).cast::<Attribute>();
            for index in 0..size {
                let attribute = attributes.add(index);
                let name = attribute.cast::<NonNull<QualifiedNameImpl>>().read();
                drop(ak::Utf16String::from_raw_owned(attribute.cast::<usize>().add(1).read()));
                qualified_name::release(main_thread, name);
            }
            drop((*list).id.replace(None));
            (*list).classes.clear(main_thread);
            // NB: The destroy paths all run on the main thread, which the block's state asks for, see
            //     ElementDataHeader.
            let inline_declarations = (*list).inline_declarations.replace(core::ptr::null_mut());
            if !inline_declarations.is_null() {
                drop(Box::from_raw(inline_declarations));
            }
            *self.0.get() = core::ptr::null_mut();
            Self::deallocate(list, capacity, has_prefix);
        }
    }
}

/// A reference to an attribute list that elements can adopt as theirs, see ElementDataField::share(). Whoever holds
/// one gives it back with release().
pub(super) struct SharedElementData(NonNull<ElementDataHeader>);

impl SharedElementData {
    /// The list is immutable while this reference keeps it alive.
    #[inline(always)]
    pub(super) fn attributes(&self) -> &[Attribute] {
        // SAFETY: This holds a reference to the list, which nothing writes while it does.
        unsafe {
            let list = self.0.as_ptr();
            ak::slice_from_raw_parts(list.add(1).cast::<Attribute>(), *(*list).size.get() as usize)
        }
    }

    /// Whether an element that adopts the list can take the declarations it holds as its own: where it holds none, or
    /// where they are shareable, see ElementDataHeader.
    #[inline(always)]
    pub(super) fn inline_declarations_can_be_adopted(&self) -> bool {
        // SAFETY: This holds a reference to the list, which nothing writes while it does.
        unsafe {
            let list = self.0.as_ptr();
            (*list).inline_declarations.get().is_null() || (*list).inline_declarations_are_shareable.get()
        }
    }

    /// Gives the reference back, which frees the list where no one else holds it.
    pub(super) fn release(self, main_thread: &mut MainThread<'_>) {
        let field = ElementDataField(UnsafeCell::new(self.0.as_ptr()));
        // SAFETY: Nothing borrows the attributes of a list through this reference.
        unsafe { field.destroy(main_thread) };
    }
}

/// Drops the attributes of an element's attribute list and frees it, for DOM::ElementData as the element is
/// destroyed.
///
/// # Safety
///
/// `list` must be the attribute list of an element that is being destroyed, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_element_data_destroy(list: &ElementDataField) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Nothing borrows the attributes of an element that is being destroyed.
    unsafe { list.destroy(&mut main_thread) }
}

const _: () = assert!(size_of::<ElementDataField>() == 8 && align_of::<ElementDataField>() == 8);

// The flags of an element's core, a bit each in its flags byte, which C++ sets where the state they stand for changes.

/// Whether the element's custom element registry is its node document's custom element registry, which is then a global
/// custom element registry, and so the document's effective global custom element registry. DOM::Element keeps this
/// flag instead of a reference to the registry. C++ keeps it as the element's registry changes, and Rust sets it on a
/// copy it makes.
/// https://dom.spec.whatwg.org/#element-custom-element-registry
pub const ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY: u8 = 1 << 0;
/// Whether the element is a form-associated custom element, which has the insertion steps, removing steps, moving
/// steps and attribute change steps of a form-associated element. C++ keeps it as the element's custom element
/// definition changes.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#form-associated-custom-element
pub const ELEMENT_IS_FORM_ASSOCIATED_CUSTOM: u8 = 1 << 1;
/// Whether the element is an inert HTML element.
/// https://html.spec.whatwg.org/multipage/interaction.html#inert
pub const ELEMENT_IS_INERT: u8 = 1 << 2;
/// Whether the element is an HTML element whose contenteditable attribute is in a state other than "inherit".
pub const ELEMENT_HAS_CONTENT_EDITABLE_STATE: u8 = 1 << 3;
/// Whether the element may have synthetic pseudo-elements, which C++ sets as it first makes one, and never clears.
pub const ELEMENT_MAY_HAVE_SYNTHETIC_PSEUDO_ELEMENTS: u8 = 1 << 4;
/// Whether the element is custom, which set_custom_element_state() keeps, see element.rs.
/// https://dom.spec.whatwg.org/#concept-element-custom
pub const ELEMENT_IS_CUSTOM: u8 = 1 << 5;
/// Whether the style of a child of the element read the child's place among its siblings, which C++ sets as it computes
/// that style, and never clears.
pub const ELEMENT_CHILD_STYLE_USES_TREE_COUNTING_FUNCTION: u8 = 1 << 6;
/// Whether the element holds a style node whose initial features its style engine has not been told yet, which C++ keeps
/// as it defers and publishes them. Until they are published, they say what the element is, so a change to one of the
/// facts they carry stages nothing.
pub const ELEMENT_INITIAL_STYLE_FEATURES_PENDING: u8 = 1 << 7;

// The ELEMENT_EXTRA_* flags, of an element's extra_flags.

/// Whether the element has a DOMTokenList for its class attribute, which C++ sets as it makes it, and never clears.
pub const ELEMENT_EXTRA_HAS_CLASS_LIST: u8 = 1 << 0;
/// Whether the element is contained in its node document's top layer, which Rust keeps, see top_layer.rs.
/// https://drafts.csswg.org/css-position-4/#document-top-layer
pub const ELEMENT_EXTRA_CONTAINED_IN_TOP_LAYER: u8 = 1 << 1;
/// Whether the element is in the top layer, which Rust keeps, see top_layer.rs, and C++ reads.
/// https://drafts.csswg.org/css-position-4/#in-the-top-layer
pub const ELEMENT_EXTRA_IN_TOP_LAYER: u8 = 1 << 2;
/// Whether the element is rendered in the top layer, which Rust keeps, see top_layer.rs, and the style engine and
/// layout read.
/// https://drafts.csswg.org/css-position-4/#render-in-the-top-layer
pub const ELEMENT_EXTRA_RENDERED_IN_TOP_LAYER: u8 = 1 << 3;
/// The fullscreen flag of the element, which Rust keeps, see fullscreen.rs, and the style engine reads.
/// https://fullscreen.spec.whatwg.org/#fullscreen-flag
pub const ELEMENT_EXTRA_FULLSCREEN: u8 = 1 << 4;
/// Whether the element was last made fullscreen through the prefixed API, which Rust keeps, see fullscreen.rs.
pub const ELEMENT_EXTRA_FULLSCREEN_WEBKIT_REQUEST: u8 = 1 << 5;
/// Whether the element has a DOMTokenList of a reflected IDL attribute in its rarer extras, which Rust sets as it makes
/// one, and never clears, see html/reflected_token_lists.rs.
pub const ELEMENT_EXTRA_HAS_REFLECTED_TOKEN_LISTS: u8 = 1 << 6;
/// Whether the element has an object of a reflecting IDL attribute of SVG in its rarer extras, which Rust sets as it
/// makes one, and never clears, see svg/reflected_objects.rs.
pub const ELEMENT_EXTRA_HAS_SVG_REFLECTED_OBJECTS: u8 = 1 << 7;

/// Whether script changed the declarations of the element's style attribute since C++ last wrote them to the attribute,
/// which C++ does as the attribute is next read.
pub const ELEMENT_STATE_STYLE_ATTRIBUTE_IS_DIRTY: u8 = 1 << 2;
/// Whether the element is being activated, which is set as the pointer or a key presses it, see
/// css/element_states.rs.
/// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-active
pub const ELEMENT_STATE_BEING_ACTIVATED: u8 = 1 << 0;
/// Whether `:focus-within` holds on the element, as one walk up from the focused area marks it for the arrivals of a
/// subtree, see css/element_states.rs.
pub const ELEMENT_STATE_MARKED_ON_FOCUS_WITHIN_CHAIN: u8 = 1 << 1;
/// Whether the element, which a URL's fragment may indicate, is on the stack of open elements of the HTML parser of its
/// document, which the parser sets as it makes the element and clears as it pops it, see html/parser.rs.
pub const ELEMENT_STATE_OPEN_IN_PARSER: u8 = 1 << 3;
/// The Content Security Policy check of the style attribute is made once the element is connected or script reads it.
pub const ELEMENT_STATE_STYLE_ATTRIBUTE_AWAITS_CONTENT_SECURITY_POLICY_CHECK: u8 = 1 << 4;
/// Whether the proximity to the viewport of the element is determined.
/// https://drafts.csswg.org/css-contain/#proximity-to-the-viewport
pub(crate) const ELEMENT_STATE_PROXIMITY_TO_THE_VIEWPORT_IS_DETERMINED: u8 = 1 << 5;
/// Whether the element is close to the viewport, where its proximity to the viewport is determined.
pub(crate) const ELEMENT_STATE_IS_CLOSE_TO_THE_VIEWPORT: u8 = 1 << 6;
/// https://drafts.csswg.org/css-view-transitions-1/#captured-in-a-view-transition
pub const ELEMENT_STATE_CAPTURED_IN_A_VIEW_TRANSITION: u8 = 1 << 7;

/// The type attribute states of an input element that Rust tells apart, as the class state of the element, numbered
/// as C++'s HTML::HTMLInputElement::TypeAttributeState numbers them.
/// https://html.spec.whatwg.org/multipage/input.html#attr-input-type
pub const INPUT_TYPE_STATE_HIDDEN: u8 = 0;
pub const INPUT_TYPE_STATE_TEXT: u8 = 1;
pub const INPUT_TYPE_STATE_SEARCH: u8 = 2;
pub const INPUT_TYPE_STATE_TELEPHONE: u8 = 3;
pub const INPUT_TYPE_STATE_URL: u8 = 4;
pub const INPUT_TYPE_STATE_EMAIL: u8 = 5;
pub const INPUT_TYPE_STATE_PASSWORD: u8 = 6;
pub const INPUT_TYPE_STATE_DATE: u8 = 7;
pub const INPUT_TYPE_STATE_MONTH: u8 = 8;
pub const INPUT_TYPE_STATE_WEEK: u8 = 9;
pub const INPUT_TYPE_STATE_TIME: u8 = 10;
pub const INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME: u8 = 11;
pub const INPUT_TYPE_STATE_NUMBER: u8 = 12;
pub const INPUT_TYPE_STATE_RANGE: u8 = 13;
pub const INPUT_TYPE_STATE_COLOR: u8 = 14;
pub const INPUT_TYPE_STATE_CHECKBOX: u8 = 15;
pub const INPUT_TYPE_STATE_RADIO_BUTTON: u8 = 16;
pub const INPUT_TYPE_STATE_FILE_UPLOAD: u8 = 17;
pub const INPUT_TYPE_STATE_SUBMIT_BUTTON: u8 = 18;
pub const INPUT_TYPE_STATE_IMAGE_BUTTON: u8 = 19;
pub const INPUT_TYPE_STATE_RESET_BUTTON: u8 = 20;
pub const INPUT_TYPE_STATE_BUTTON: u8 = 21;

/// The type attribute states of a button element, as the class state of the element, which Rust keeps.
/// https://html.spec.whatwg.org/multipage/form-elements.html#attr-button-type
pub const BUTTON_TYPE_STATE_SUBMIT: u8 = 0;
pub const BUTTON_TYPE_STATE_RESET: u8 = 1;
pub const BUTTON_TYPE_STATE_BUTTON: u8 = 2;
pub const BUTTON_TYPE_STATE_AUTO: u8 = 3;

/// The selectedness of an option element, as a bit of the class state of the element, which Rust keeps.
/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-option-selectedness
pub const OPTION_SELECTEDNESS: u8 = 1 << 0;

/// The is modal flag of a dialog element, as a bit of the class state of the element, which Rust keeps and the style
/// engine reads.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#is-modal
pub const DIALOG_IS_MODAL: u8 = 1 << 0;

/// Whether a form element is firing submission events, as a bit of the class state of the element, which Rust keeps.
/// https://html.spec.whatwg.org/multipage/forms.html#firing-submission-events
pub const FORM_FIRING_SUBMISSION_EVENTS: u8 = 1 << 0;

/// Whether a form element is locked for reset, as a bit of the class state of the element, which Rust keeps.
/// https://html.spec.whatwg.org/multipage/forms.html#locked-for-reset
pub const FORM_LOCKED_FOR_RESET: u8 = 1 << 1;

/// Whether a form element is constructing an entry list, as a bit of the class state of the element, which C++ sets
/// while it constructs one.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#constructing-entry-list
pub const FORM_CONSTRUCTING_ENTRY_LIST: u8 = 1 << 2;
/// The dirtiness of an option element, as a bit of the class state of the element, which Rust keeps.
/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-option-dirtiness
pub const OPTION_DIRTINESS: u8 = 1 << 1;

/// Whether a task that tells the input elements that use a datalist element as their suggestions source element that
/// its options changed is queued, as a bit of the class state of the element, which Rust keeps.
pub const DATA_LIST_INPUT_NOTIFICATION_QUEUED: u8 = 1 << 0;

/// Whether a selectedcontent element is disabled, as a bit of the class state of the element, which Rust keeps.
/// https://html.spec.whatwg.org/multipage/form-elements.html#selectedcontent-disabled
pub const SELECTEDCONTENT_DISABLED: u8 = 1 << 0;

/// The state that names an element, which C++ embeds in DOM::Element as its only storage of it.
/// https://dom.spec.whatwg.org/#concept-element
#[derive(Trace)]
#[repr(C)]
pub struct ElementCore {
    // NB: C++ sets the name as it constructs the element, and only changes its prefix after that.
    qualified_name: QualifiedNameField,
    /// The element's attributes, with the element's ID and classes, which the list keeps with them.
    /// https://dom.spec.whatwg.org/#concept-element-attribute
    data: ElementDataField,
    /// A filter over the local names of the attributes and the classes of this element and its descendants: a name
    /// whose bit is clear is on none of them. It only ever gains bits.
    subtree_name_filter: Cell<u64>,
    /// The ELEMENT_STATE_* flags.
    state_flags: Cell<u8>,
    /// The ELEMENT_* flags.
    flags: Cell<u8>,
    /// The ELEMENT_EXTRA_* flags: whether the element has the objects that reflect its attributes, and where it is
    /// with respect to the top layer.
    extra_flags: Cell<u8>,
    /// A state of the element that its class keeps here: the type attribute state of an input element or a button
    /// element, see INPUT_TYPE_STATE_* and BUTTON_TYPE_STATE_*, which C++ writes for an input element and Rust for a
    /// button element as the state changes, or the flags of a label element, an option element, see OPTION_*, a datalist
    /// element, a selectedcontent element, a dialog element, see DIALOG_IS_MODAL, or an SVG element, see
    /// svg::style_references, which Rust keeps.
    class_state: Cell<u8>,
    /// https://dom.spec.whatwg.org/#concept-element-shadow-root
    shadow_root: ShadowRootMember,
    /// The generation of the parent's child list that `child_index` and `child_index_of_type` were counted in.
    /// See child_index.rs.
    #[gc(untraced)]
    parent_child_index_generation: Cell<SmallGeneration>,
    /// The element's 1-based index among its element siblings, or 0 where it is not counted yet.
    child_index: Cell<u32>,
    /// The element's 1-based index among its element siblings with its local name and namespace, or 0 where it is not
    /// counted yet.
    child_index_of_type: Cell<u32>,
    /// https://dom.spec.whatwg.org/#slotable-assigned-slot
    assigned_slot: ElementMember,
    /// The ELEMENT_STYLE_* flags.
    style_flags: Cell<u16>,
    /// A CustomElementState, see element.rs.
    /// https://dom.spec.whatwg.org/#concept-element-custom-element-state
    custom_element_state: Cell<u8>,
    /// The state of an HTML element that fits in bits, see the HTML_ELEMENT_STATE_* masks. Only an HTML element reads
    /// or writes it.
    html_element_state: Cell<u8>,
    /// The CSSOM object of the declarations of the element's style attribute, from the first time it is asked for.
    /// https://drafts.csswg.org/cssom/#dom-elementcssinlinestyle-style
    inline_style: InterfaceCellMember,
    /// The cached language of the element, see language.rs.
    lang_value: OptionalStringField,
    /// The style C++ installed for the element last.
    installed_style: InstalledStyleField,
    /// The generation of the last move of a style in the element's shadow-including subtree, see
    /// note_subtree_style_moved().
    animation_subtree_style_generation: Cell<u64>,
}

// NB: C++ sees this as a GC::Member of the object it holds, see build.rs.
type InterfaceCellMember = InterfaceObjectMember;

/// What the element's latest style computation read, and what style computations read of the element.
pub const ELEMENT_STYLE_USES_ATTR_CSS_FUNCTION: u16 = 1 << 0;
pub const ELEMENT_STYLE_USES_IF_CSS_FUNCTION: u16 = 1 << 1;
pub const ELEMENT_STYLE_DEPENDS_ON_VIEWPORT_METRICS: u16 = 1 << 2;
pub const ELEMENT_STYLE_USES_CUSTOM_FUNCTION: u16 = 1 << 3;
pub const ELEMENT_STYLE_DEPENDS_ON_SIZE_CONTAINER_QUERY: u16 = 1 << 4;
pub const ELEMENT_STYLE_DEPENDS_ON_STYLE_CONTAINER_QUERY: u16 = 1 << 5;
pub const ELEMENT_STYLE_IS_STYLE_QUERY_CONTAINER: u16 = 1 << 6;
pub const ELEMENT_STYLE_IS_SIZE_QUERY_CONTAINER: u16 = 1 << 7;
pub const ELEMENT_STYLE_USES_TREE_COUNTING_FUNCTION: u16 = 1 << 8;
/// Whether an intersection observer was made with the element as its root.
// NB: This is no style state, but the other flags of an element are full.
pub const ELEMENT_STYLE_IS_INTERSECTION_OBSERVER_ROOT: u16 = 1 << 9;

/// A reference to the record of a style, or null, laid out as C++'s CSS::InstalledStyle.
#[repr(transparent)]
pub struct InstalledStyleField(Cell<*const Record>);

impl Default for InstalledStyleField {
    fn default() -> Self {
        Self::none()
    }
}

impl InstalledStyleField {
    #[inline(always)]
    const fn none() -> Self {
        Self(Cell::new(core::ptr::null()))
    }

    #[inline(always)]
    fn is_none(&self) -> bool {
        self.0.get().is_null()
    }

    /// # Safety
    ///
    /// Nothing may install another style during the borrow.
    #[inline(always)]
    pub(super) unsafe fn get(&self) -> Option<&Record> {
        // SAFETY: The field holds a reference to the record, and the caller guarantees that it keeps it.
        unsafe { self.0.get().as_ref() }
    }

    /// # Safety
    ///
    /// Nothing may borrow the record from the field.
    #[inline(always)]
    pub(super) unsafe fn replace(&self, record: Option<Arc<Record>>) -> Option<Arc<Record>> {
        let held_before = self.0.replace(record.map_or(core::ptr::null(), Arc::into_raw));
        // SAFETY: The field held a reference, as an Arc gave it up.
        (!held_before.is_null()).then(|| unsafe { Arc::from_raw(held_before) })
    }

    /// Lets go of the record.
    ///
    /// # Safety
    ///
    /// Nothing may borrow the record from the field.
    #[inline(always)]
    pub(super) unsafe fn clear(&self) {
        // SAFETY: Guaranteed by the caller.
        drop(unsafe { self.replace(None) });
    }
}

/// Where Element::RareData keeps its ElementRareCore, in bytes from its start, right after Node::RareData, which
/// Element.cpp asserts.
pub const RARE_DATA_ELEMENT_CORE_OFFSET: usize = 40;

/// The state that few elements have, which C++ embeds in Element::RareData and visits.
#[repr(C)]
pub struct ElementRareCore {
    /// https://dom.spec.whatwg.org/#dom-element-classlist
    pub(super) class_list: InterfaceCellMember,
    /// https://drafts.css-houdini.org/css-typed-om-1/#dom-elementcssinlinestyle-attributestylemap
    pub(super) attribute_style_map: InterfaceCellMember,
    /// The cell of the intersection observers that observe the element, which the bindings make, or null.
    /// https://www.w3.org/TR/intersection-observer/#dom-element-registeredintersectionobservers-slot
    pub(super) registered_intersection_observers: ForeignCellMember,
    /// The cell of the resize observers that observe the element, which the bindings make, or null.
    /// https://drafts.csswg.org/resize-observer-1/#lifetime
    pub(super) registered_resize_observers: ForeignCellMember,
}

impl super::direct_getters::Fields {
    pub const HTML_OPTION_ELEMENT_SELECTED: Field = Field::flag(
        offset_of!(super::prefix::ElementPrefix, core) + offset_of!(ElementCore, class_state),
        OPTION_SELECTEDNESS,
    );
}

impl ElementCore {
    /// The core of a new element named `name`, whose reference passes to it, with the ELEMENT_* flags `flags`, and
    /// otherwise as DOM::Element's constructor makes it: without an ID, classes, attributes, shadow root or assigned
    /// slot, and with no child index counted.
    #[inline(always)]
    pub(super) fn new(name: NonNull<QualifiedNameImpl>, flags: u8) -> Self {
        Self {
            qualified_name: QualifiedNameField::from_owned(name),
            data: ElementDataField::new(),
            subtree_name_filter: Cell::new(0),
            state_flags: Cell::new(0),
            flags: Cell::new(flags),
            extra_flags: Cell::new(0),
            class_state: Cell::new(0),
            shadow_root: ShadowRootMember::null(),
            parent_child_index_generation: Cell::new(SmallGeneration::NEVER),
            child_index: Cell::new(0),
            child_index_of_type: Cell::new(0),
            assigned_slot: ElementMember::new(None),
            style_flags: Cell::new(0),
            custom_element_state: Cell::new(CUSTOM_ELEMENT_STATE_UNDEFINED),
            html_element_state: Cell::new(HTML_ELEMENT_STATE_OF_NEW_ELEMENT),
            inline_style: InterfaceObjectMember::null(),
            lang_value: OptionalStringField::none(),
            installed_style: InstalledStyleField::none(),
            animation_subtree_style_generation: Cell::new(0),
        }
    }

    /// The state the element's class keeps in the core, see `class_state`.
    #[inline(always)]
    pub(crate) fn class_state(&self) -> u8 {
        self.class_state.get()
    }

    /// Sets the state the element's class keeps in the core, see `class_state`.
    #[inline(always)]
    pub(crate) fn set_class_state(&self, state: u8) {
        self.class_state.set(state);
    }

    /// Whether the core holds what new() writes into the core of a new element, but for the name, for C++ to check that
    /// new() makes the core as DOM::Element's constructor does.
    pub(super) fn holds_new_fields_but_name(&self) -> bool {
        self.data.header().is_null()
            && self.subtree_name_filter.get() == 0
            && self.state_flags.get() == 0
            && self.flags.get() == 0
            && self.extra_flags.get() == 0
            && self.class_state.get() == 0
            && self.shadow_root.get().is_none()
            && self.parent_child_index_generation.get() == SmallGeneration::NEVER
            && self.child_index.get() == 0
            && self.child_index_of_type.get() == 0
            && self.assigned_slot.get().is_none()
            && self.style_flags.get() == 0
            && self.custom_element_state.get() == CUSTOM_ELEMENT_STATE_UNDEFINED
            && self.html_element_state.get() == HTML_ELEMENT_STATE_OF_NEW_ELEMENT
            && self.inline_style.get().is_none()
            && self.lang_value.get().is_none()
            && self.installed_style.is_none()
            && self.animation_subtree_style_generation.get() == 0
    }

    /// Releases what the core of an element that is being destroyed holds: its name, its ID, its classes, the
    /// declarations of its style attribute, its attributes, its cached language and its installed style. It leaves each
    /// field as its C++ destructor takes an empty one to be, so that the destructor of DOM::Element can still run over
    /// the core.
    ///
    /// # Safety
    ///
    /// The element must be being destroyed, and nothing but the destructor of DOM::Element may read the core after
    /// this.
    #[inline(always)]
    pub(super) unsafe fn release(&self, main_thread: &mut MainThread<'_>) {
        // SAFETY: Guaranteed by the caller.
        unsafe {
            self.qualified_name.release_leaving_null(main_thread);
            self.data.destroy(main_thread);
            drop(self.lang_value.replace(None));
            self.installed_style.clear();
        }
    }

    /// The ELEMENT_STYLE_* flags.
    #[inline(always)]
    pub(crate) fn style_flags(&self) -> u16 {
        self.style_flags.get()
    }

    #[inline(always)]
    pub(super) fn set_style_flags(&self, flags: u16) {
        self.style_flags.set(flags);
    }

    #[inline(always)]
    pub(super) fn installed_style(&self) -> &InstalledStyleField {
        &self.installed_style
    }

    #[inline(always)]
    pub(super) fn animation_subtree_style_generation(&self) -> &Cell<u64> {
        &self.animation_subtree_style_generation
    }

    /// A CUSTOM_ELEMENT_STATE_* number.
    /// https://dom.spec.whatwg.org/#concept-element-custom-element-state
    #[inline(always)]
    pub(super) fn custom_element_state(&self) -> u8 {
        self.custom_element_state.get()
    }

    #[inline(always)]
    pub(super) fn set_custom_element_state(&self, state: u8) {
        self.custom_element_state.set(state);
    }

    /// The HTML_ELEMENT_STATE_* bits of an HTML element.
    #[inline(always)]
    pub(super) fn html_element_state(&self) -> u8 {
        self.html_element_state.get()
    }

    #[inline(always)]
    pub(super) fn set_html_element_state(&self, state: u8) {
        self.html_element_state.set(state);
    }

    /// The CSSOM object of the declarations of the element's style attribute, where it was asked for.
    #[inline(always)]
    pub(super) fn inline_style(&self) -> &InterfaceObjectMember {
        &self.inline_style
    }

    /// Whether the element's style attribute has declarations, in the element's data or in their CSSOM object.
    #[inline(always)]
    pub(super) fn has_inline_style(&self) -> bool {
        self.data.inline_declarations().is_some() || self.inline_style.get().is_some()
    }

    /// The cached language of the element.
    #[inline(always)]
    pub(super) fn lang_value(&self) -> &OptionalStringField {
        &self.lang_value
    }

    /// https://dom.spec.whatwg.org/#concept-element-qualified-name
    #[inline(always)]
    pub fn qualified_name(&self) -> &QualifiedNameField {
        &self.qualified_name
    }

    pub(crate) fn has_bdi_local_name(&self) -> bool {
        self.qualified_name().parts().local_name_facts() & qualified_name::LOCAL_NAME_IS_BDI != 0
    }

    pub(crate) fn may_have_value_or_checked_attribute(&self) -> bool {
        self.data.attribute_name_facts() & qualified_name::LOCAL_NAME_IS_READ_BY_INPUT_RESET != 0
    }

    pub(crate) fn may_have_dir_attribute(&self) -> bool {
        self.data.attribute_name_facts() & qualified_name::LOCAL_NAME_IS_DIR != 0
    }

    pub(crate) fn may_have_lang_attribute(&self) -> bool {
        self.data.attribute_name_facts() & qualified_name::LOCAL_NAME_IS_LANG != 0
    }

    /// https://dom.spec.whatwg.org/#concept-id
    #[inline(always)]
    pub fn id(&self) -> Option<&FlyStringField> {
        self.data.id()
    }

    /// https://dom.spec.whatwg.org/#concept-class
    #[inline(always)]
    pub fn classes(&self) -> &[FlyStringField] {
        self.data.classes()
    }

    /// https://dom.spec.whatwg.org/#concept-element-attribute
    #[inline(always)]
    pub fn attributes(&self) -> &[Attribute] {
        self.data.as_slice()
    }

    #[inline(always)]
    pub(super) fn data(&self) -> &ElementDataField {
        &self.data
    }

    #[inline(always)]
    pub fn subtree_name_filter(&self) -> u64 {
        self.subtree_name_filter.get()
    }

    #[inline(always)]
    pub(super) fn subtree_name_filter_cell(&self) -> &Cell<u64> {
        &self.subtree_name_filter
    }

    #[inline(always)]
    pub(super) fn id_field(&self) -> &OptionalFlyStringField {
        self.data.id_field()
    }

    #[inline(always)]
    pub(super) fn class_names(&self) -> &ClassNamesField {
        self.data.class_names()
    }

    #[inline(always)]
    pub fn extra_flags(&self) -> u8 {
        self.extra_flags.get()
    }

    #[inline(always)]
    pub(crate) fn set_extra_flags(&self, flags: u8) {
        self.extra_flags.set(flags);
    }

    #[inline(always)]
    pub(crate) fn has_state_flag(&self, flag: u8) -> bool {
        self.state_flags.get() & flag != 0
    }

    #[inline(always)]
    pub(crate) fn set_state_flag(&self, flag: u8, value: bool) {
        let flags = self.state_flags.get();
        self.state_flags.set(if value { flags | flag } else { flags & !flag });
    }

    #[inline(always)]
    pub fn style_attribute_is_dirty(&self) -> bool {
        self.has_state_flag(ELEMENT_STATE_STYLE_ATTRIBUTE_IS_DIRTY)
    }

    #[inline(always)]
    pub fn flags(&self) -> u8 {
        self.flags.get()
    }

    /// Sets or unsets `flag`, one of the ELEMENT_* flags.
    #[inline(always)]
    pub(crate) fn set_flag(&self, flag: u8, value: bool) {
        let flags = self.flags.get();
        self.flags.set(if value { flags | flag } else { flags & !flag });
    }

    /// https://dom.spec.whatwg.org/#concept-element-shadow-root
    #[inline(always)]
    pub fn shadow_root(&self) -> Option<NodePointer> {
        self.shadow_root.get()
    }

    /// Sets the shadow root, see shadow_root.rs.
    #[inline(always)]
    pub(super) fn set_shadow_root(&self, shadow_root: Option<NodePointer>) {
        self.shadow_root.set(shadow_root);
    }

    /// https://dom.spec.whatwg.org/#slotable-assigned-slot
    #[inline(always)]
    pub fn assigned_slot(&self) -> Option<NodePointer> {
        self.assigned_slot.get()
    }

    pub(super) fn set_assigned_slot(&self, slot: Option<NodePointer>) {
        self.assigned_slot.set(slot);
    }

    #[inline(always)]
    pub(super) fn parent_child_index_generation(&self) -> &Cell<SmallGeneration> {
        &self.parent_child_index_generation
    }

    #[inline(always)]
    pub(super) fn child_index(&self) -> &Cell<u32> {
        &self.child_index
    }

    #[inline(always)]
    pub(super) fn child_index_of_type(&self) -> &Cell<u32> {
        &self.child_index_of_type
    }
}

#[cfg(test)]
impl ClassNamesField {
    /// The classes `classes`, which the test leaks.
    pub(crate) fn for_test(classes: &[&str]) -> Self {
        let field = Self::new();
        for class in classes {
            // SAFETY: Nothing borrows the classes yet.
            unsafe { field.append(ak::Utf16FlyString::from_utf8(class)) };
        }
        field
    }
}

#[cfg(test)]
impl ElementCore {
    pub(crate) fn for_test(qualified_name: QualifiedNameField) -> Self {
        Self {
            qualified_name,
            data: ElementDataField(UnsafeCell::new(core::ptr::null_mut())),
            subtree_name_filter: Cell::new(0),
            state_flags: Cell::new(0),
            flags: Cell::new(0),
            extra_flags: Cell::new(0),
            class_state: Cell::new(0),
            shadow_root: ShadowRootMember::null_for_test(),
            parent_child_index_generation: Cell::new(SmallGeneration::NEVER),
            child_index: Cell::new(0),
            child_index_of_type: Cell::new(0),
            assigned_slot: ElementMember::null_for_test(),
            style_flags: Cell::new(0),
            custom_element_state: Cell::new(CUSTOM_ELEMENT_STATE_UNDEFINED),
            html_element_state: Cell::new(HTML_ELEMENT_STATE_OF_NEW_ELEMENT),
            inline_style: InterfaceObjectMember::null(),
            lang_value: OptionalStringField::none(),
            installed_style: InstalledStyleField::none(),
            animation_subtree_style_generation: Cell::new(0),
        }
    }

    /// Sets the classes, in a list the test leaks.
    pub(crate) fn set_classes_for_test(&mut self, classes: &[&str]) {
        let list = self.data.ensure_header();
        // SAFETY: The header is live, and the test holds the only reference to the core.
        unsafe { (&raw mut (*list).classes).write(ClassNamesField::for_test(classes)) };
    }

    pub(crate) fn set_shadow_root_for_test(&self, shadow_root: Option<NodePointer>) {
        self.shadow_root.set_for_test(shadow_root);
    }

    pub(crate) fn set_assigned_slot_for_test(&self, slot: Option<NodePointer>) {
        self.assigned_slot.set_for_test(slot);
    }

    /// The core with the attributes `attributes`, in a list the test leaks.
    pub(crate) fn with_attributes_for_test(self, attributes: Vec<(QualifiedNameField, &str)>) -> Self {
        self.data.reserve(attributes.len());
        for (name, value) in attributes {
            let value = ak::Utf16String::from_utf16(&value.encode_utf16().collect::<Vec<_>>());
            // SAFETY: Nothing borrows the attributes. The list takes over the test's reference to the name.
            unsafe { self.data.append(NonNull::from(name.parts()), value) };
        }
        self
    }

    pub(crate) fn with_flags_for_test(self, flags: u8) -> Self {
        self.flags.set(flags);
        self
    }

    pub(crate) fn with_subtree_name_filter_for_test(self, filter: u64) -> Self {
        self.subtree_name_filter.set(filter);
        self
    }

    pub(crate) fn with_id_for_test(self, id: &str) -> Self {
        let list = self.data.ensure_header();
        // SAFETY: The header is live, and the test holds the only reference to the core.
        unsafe { (&raw mut (*list).id).write(OptionalFlyStringField::for_test(Some(id))) };
        self
    }

    pub(crate) fn with_classes_for_test(mut self, classes: &[&str]) -> Self {
        self.set_classes_for_test(classes);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identities(classes: &[FlyStringField]) -> Vec<usize> {
        classes.iter().map(FlyStringField::raw_identity).collect()
    }

    fn expected(classes: &[&str]) -> Vec<usize> {
        classes
            .iter()
            .map(|class| FlyStringField::for_test(class).raw_identity())
            .collect()
    }

    #[test]
    fn classes_are_read_in_place_or_from_the_outline_list() {
        assert!(ClassNamesField::for_test(&[]).as_slice().is_empty());
        assert_eq!(
            identities(ClassNamesField::for_test(&["a"]).as_slice()),
            expected(&["a"])
        );
        assert_eq!(
            identities(ClassNamesField::for_test(&["a", "b", "c"]).as_slice()),
            expected(&["a", "b", "c"])
        );
        let many = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
        assert_eq!(identities(ClassNamesField::for_test(&many).as_slice()), expected(&many));
    }

    #[test]
    fn taking_or_clearing_the_classes_leaves_none() {
        for classes in [&["a"][..], &["a", "b", "c", "d", "e"][..]] {
            let field = ClassNamesField::for_test(classes);
            // SAFETY: Nothing borrows the classes.
            let taken = unsafe { field.take() };
            assert!(field.is_new());
            assert_eq!(identities(taken.as_slice()), expected(classes));
            // SAFETY: The test stands in for the main thread.
            let mut main_thread = unsafe { main_thread() };
            taken.release(&mut main_thread);
            // SAFETY: Nothing borrows the classes.
            unsafe { field.append(ak::Utf16FlyString::from_utf8("z")) };
            assert_eq!(identities(field.as_slice()), expected(&["z"]));
            // SAFETY: Nothing borrows the classes.
            unsafe { field.clear(&mut main_thread) };
            assert!(field.is_new() && field.as_slice().is_empty());
        }
    }

    #[test]
    fn attributes_are_read_in_order_from_their_list() {
        let core = ElementCore::for_test(QualifiedNameField::for_test("a", None));
        assert!(core.attributes().is_empty());
        let core = core.with_attributes_for_test(vec![
            (QualifiedNameField::for_test("href", None), "https://example.com/"),
            (
                QualifiedNameField::for_test("href", Some("http://www.w3.org/1999/xlink")),
                "",
            ),
        ]);
        let attributes = core.attributes();
        assert_eq!(attributes.len(), 2);
        assert_eq!(
            attributes[0].name().local_name().raw_identity(),
            FlyStringField::for_test("href").raw_identity()
        );
        assert!(attributes[0].name().namespace().is_none());
        assert!(matches!(
            attributes[0].value().units(),
            ak::Utf16StringUnits::Ascii(b"https://example.com/")
        ));
        assert!(attributes[1].name().namespace().is_some());
        assert!(matches!(
            attributes[1].value().units(),
            ak::Utf16StringUnits::Ascii(b"")
        ));
    }

    #[test]
    fn input_reset_reads_attribute_names_even_on_a_shared_list() {
        let input = || ElementCore::for_test(QualifiedNameField::for_test("input", None));
        let element = input()
            .with_attributes_for_test(vec![
                (QualifiedNameField::for_test("class", None), "checked"),
                (QualifiedNameField::for_test("type", None), "checkbox"),
                (QualifiedNameField::for_test("name", None), "value"),
            ])
            .with_subtree_name_filter_for_test(u64::MAX);
        assert!(!element.may_have_value_or_checked_attribute());

        for name in ["value", "checked"] {
            let source = input().with_attributes_for_test(vec![(QualifiedNameField::for_test(name, None), "")]);
            let shared = source.data().share().unwrap();
            let other = input();
            other.data().adopt(&shared);
            shared.release(&mut MainThread::for_test());
            assert!(other.may_have_value_or_checked_attribute());
        }
    }

    #[test]
    fn attribute_name_facts_follow_the_list_when_it_is_copied_and_grown() {
        let element = || ElementCore::for_test(QualifiedNameField::for_test("div", None));
        let original = element().with_attributes_for_test(vec![
            (QualifiedNameField::for_test("dir", Some("urn:test")), "auto"),
            (QualifiedNameField::for_test("id", None), "key"),
        ]);
        assert_eq!(
            original.data().attribute_name_facts() & qualified_name::LOCAL_NAME_IS_DIR,
            0
        );
        let shared = original.data().share().unwrap();
        let other = element();
        other.data().adopt(&shared);
        shared.release(&mut MainThread::for_test());

        let other = other.with_attributes_for_test(vec![(QualifiedNameField::for_test("dir", None), "auto")]);
        other.data().reserve(32);
        other.data().ensure_attribute_map();
        let facts = other.data().attribute_name_facts();
        assert_ne!(facts & qualified_name::LOCAL_NAME_IS_DIR, 0);
        assert_ne!(facts & qualified_name::LOCAL_NAME_IS_ID, 0);
        assert_ne!(facts & qualified_name::LOCAL_NAME_IS_READ_BY_CONNECTING_ELEMENT, 0);
        assert_eq!(
            original.data().attribute_name_facts() & qualified_name::LOCAL_NAME_IS_DIR,
            0
        );
    }

    #[test]
    fn the_id_is_none_until_set() {
        let core = ElementCore::for_test(QualifiedNameField::for_test("div", None));
        assert!(core.id().is_none());
        let core = core.with_id_for_test("main");
        assert_eq!(
            core.id().map(FlyStringField::raw_identity),
            Some(FlyStringField::for_test("main").raw_identity())
        );
    }
}
