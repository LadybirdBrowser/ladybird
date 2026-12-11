/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The list interfaces of SVG, https://svgwg.org/svg2-draft/types.html#TermListInterface

use core::cell::Cell;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{GcRefCell, Trace, Vm};

use crate::bindings::interface::{Interface, Ref};
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::element::CppElement;

/// The state of a list interface object that reflects an attribute of an element: its elements, whether it is read
/// only, https://svgwg.org/svg2-draft/types.html#ReadOnlyList, and the attribute.
#[derive(Trace)]
pub(crate) struct SVGList<T: Trace + 'static> {
    items: GcRefCell<Vec<T>>,
    read_only: bool,
    element: CppElement,
    #[gc(untraced)]
    reflected_attribute: Utf16FlyString,
    is_reserializing: Cell<bool>,
}

impl<T: Trace + Clone + 'static> SVGList<T> {
    pub(crate) fn new(element: CppElement, reflected_attribute: Utf16FlyString, read_only: bool) -> Self {
        Self {
            items: GcRefCell::new(Vec::new()),
            read_only,
            element,
            reflected_attribute,
            is_reserializing: Cell::new(false),
        }
    }

    pub(crate) fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub(crate) fn element(&self) -> &CppElement {
        &self.element
    }

    pub(crate) fn reflected_attribute(&self) -> &Utf16FlyString {
        &self.reflected_attribute
    }

    /// The value of the reflected attribute, or the empty string if the element has none.
    pub(crate) fn attribute_value(&self) -> Utf16String {
        self.element
            .get_attribute_ns(None, &self.reflected_attribute)
            .unwrap_or_default()
    }

    /// Whether the list is setting its reflected attribute to its own serialization, which it need not be synchronized
    /// with.
    pub(crate) fn is_reserializing(&self) -> bool {
        self.is_reserializing.get()
    }

    pub(crate) fn items(&self) -> core::cell::Ref<'_, Vec<T>> {
        self.items.borrow()
    }

    pub(crate) fn contains(&self, item: &T) -> bool
    where
        T: PartialEq,
    {
        self.items.borrow().contains(item)
    }

    pub(crate) fn push(&self, vm: &Vm, item: T) {
        self.items.borrow_mut(vm).push(item);
    }

    /// Replaces the elements of a list whose element type is not an object type.
    pub(crate) fn replace_items(&self, vm: &Vm, items: Vec<T>) {
        *self.items.borrow_mut(vm) = items;
    }

    /// Sets the reflected attribute to the value, without synchronizing the list with it.
    pub(crate) fn set_reflected_attribute(&self, value: Utf16String) {
        let was_reserializing = self.is_reserializing.replace(true);
        self.element.set_attribute_value(&self.reflected_attribute, value);
        self.is_reserializing.set(was_reserializing);
    }
}

/// What a list interface does with the elements of its list.
pub(crate) trait SVGListInterface: Interface {
    type Item: Trace + Clone + 'static;

    fn list(&self) -> &SVGList<Self::Item>;

    /// https://svgwg.org/svg2-draft/types.html#TermAttach
    fn attach(_this: &Ref<Self>, _vm: &Vm, _item: &Self::Item) {}

    /// https://svgwg.org/svg2-draft/types.html#TermDetach
    fn detach(_vm: &Vm, _item: &Self::Item) {}

    /// If newItem is an object type, and newItem is not a detached object, then a newly created object of the same type
    /// as newItem and which has the same value. Otherwise, newItem.
    fn copy_if_not_detached(_this: &Ref<Self>, _vm: &Vm, new_item: Self::Item) -> Self::Item {
        new_item
    }

    /// The serialization of the elements, which reserializing the reflected attribute sets it to.
    fn serialize(&self, vm: &Vm, items: &[Self::Item]) -> Utf16String;
}

pub(crate) fn ensure_not_read_only<L: SVGListInterface>(this: &Ref<L>) -> WebIdlResult<()> {
    if this.list().read_only {
        return Err(Exception::Dom(
            "NoModificationAllowedError",
            Utf16String::from_ascii(b"Cannot modify a read-only list"),
        ));
    }
    Ok(())
}

fn index_size_error() -> Exception {
    Exception::index_size_error(Utf16String::from_ascii(b"List index out of bounds"))
}

/// https://svgwg.org/svg2-draft/types.html#TermReserialize
pub(crate) fn reserialize_reflected_attribute<L: SVGListInterface>(this: &Ref<L>, vm: &Vm) {
    // 1. Let elements be the list of values in value.
    // 2. Let serialized elements be a list of strings, where each string is formed based on the corresponding value in
    //    elements and its type.
    // 3. Set the content attribute to a string consisting of the strings in serialized elements joined and separated by
    //    single U+0020 SPACE characters.
    let list = this.list();
    let value = this.serialize(vm, &list.items.borrow());
    list.set_reflected_attribute(value);
}

/// Detaches and then removes all elements in the list.
pub(crate) fn detach_and_remove_all<L: SVGListInterface>(this: &Ref<L>, vm: &Vm) {
    let items = core::mem::take(&mut *this.list().items.borrow_mut(vm));
    for item in &items {
        L::detach(vm, item);
    }
}

/// https://svgwg.org/svg2-draft/types.html#TermSynchronizeList, the steps for a list whose element type is an object
/// type, given the values of the reflected attribute, a function that creates a new item, and a function that sets an
/// item's value.
pub(crate) fn synchronize_items<L: SVGListInterface, V>(
    this: &Ref<L>,
    vm: &Vm,
    value: &[V],
    create_item: impl Fn() -> L::Item,
    set_item_value: impl Fn(&L::Item, &V),
) {
    let list = this.list();

    // 2. Let length be the number of items in the list.
    let mut length = list.items.borrow().len();

    // 3. Let new length be the number of values in value.
    let new_length = value.len();

    // 4. If the list element type is SVGNumber, SVGLength, DOMPoint or SVGTransform, then:
    //    1. If length > new length, then:
    if length > new_length {
        // 1. Detach each object in the list at an index greater than or equal to new length.
        // 2. Truncate the list to length new length.
        let removed = list.items.borrow_mut(vm).split_off(new_length);
        for item in &removed {
            L::detach(vm, item);
        }

        // 3. Set length to new length.
        length = new_length;
    }

    // 2. While length < new length:
    while length < new_length {
        // 1. Let item be a newly created object of the list element type.
        let item = create_item();

        // 2. Attach item to this list interface object.
        L::attach(this, vm, &item);

        // 3. Append item to the list.
        list.items.borrow_mut(vm).push(item);

        // 4. Set length to length + 1.
        length += 1;
    }

    // 3. Let index be 0.
    // 4. While index < length:
    //    1. Let item be the object in the list at index index.
    //    2. Let v be the value in value at index index.
    //    3. Set item's value to v.
    //    4. If item is an SVGTransform object, then set the components of its matrix object to match the new transform
    //       function value.
    //    5. Set index to index + 1.
    let items = list.items.borrow();
    for (item, value) in items.iter().zip(value) {
        set_item_value(item, value);
    }
}

// https://svgwg.org/svg2-draft/types.html#__svg__SVGNameList__length
pub(crate) fn length<L: SVGListInterface>(this: &L) -> u32 {
    // The length and numberOfItems IDL attributes represents the length of the list, and on getting simply return the
    // length of the list.
    u32::try_from(this.list().items.borrow().len()).expect("a list has fewer items than an index can name")
}

// https://svgwg.org/svg2-draft/types.html#__svg__SVGNameList__clear
pub(crate) fn clear<L: SVGListInterface>(this: &Ref<L>, vm: &Vm) -> WebIdlResult<()> {
    // 1. If the list is read only, then throw a NoModificationAllowedError.
    ensure_not_read_only(this)?;

    // 2. Detach and then remove all elements in the list.
    detach_and_remove_all(this, vm);

    // 3. If the list reflects an attribute, or represents the base value of an object that reflects an attribute, then
    //    reserialize the reflected attribute.
    reserialize_reflected_attribute(this, vm);
    Ok(())
}

// https://svgwg.org/svg2-draft/types.html#__svg__SVGNameList__initialize
pub(crate) fn initialize<L: SVGListInterface>(this: &Ref<L>, vm: &Vm, new_item: L::Item) -> WebIdlResult<L::Item> {
    // 1. If the list is read only, then throw a NoModificationAllowedError.
    ensure_not_read_only(this)?;

    // 2. Detach and then remove all elements in the list.
    detach_and_remove_all(this, vm);

    // 3. If newItem is an object type, and newItem is not a detached object, then set newItem to be a newly created
    //    object of the same type as newItem and which has the same (number or length) value.
    let new_item = L::copy_if_not_detached(this, vm, new_item);

    // 4. Attach newItem to the list interface object.
    L::attach(this, vm, &new_item);

    // 5. Append newItem to this list.
    this.list().items.borrow_mut(vm).push(new_item.clone());

    // 6. If the list reflects an attribute, or represents the base value of an object that reflects an attribute, then
    //    reserialize the reflected attribute.
    reserialize_reflected_attribute(this, vm);

    // 7. Return newItem.
    Ok(new_item)
}

// https://svgwg.org/svg2-draft/types.html#__svg__SVGNameList__getItem
pub(crate) fn get_item<L: SVGListInterface>(this: &L, index: u32) -> WebIdlResult<L::Item> {
    // 1. If index is greater than or equal to the length of the list, then throw an IndexSizeError.
    // 2. Return the element in the list at position index.
    this.list()
        .items
        .borrow()
        .get(index as usize)
        .cloned()
        .ok_or_else(index_size_error)
}

// https://svgwg.org/svg2-draft/types.html#__svg__SVGNameList__insertItemBefore
pub(crate) fn insert_item_before<L: SVGListInterface>(
    this: &Ref<L>,
    vm: &Vm,
    new_item: L::Item,
    index: u32,
) -> WebIdlResult<L::Item> {
    // 1. If the list is read only, then throw a NoModificationAllowedError.
    ensure_not_read_only(this)?;

    // 2. If newItem is an object type, and newItem is not a detached object, then set newItem to be a newly created
    //    object of the same type as newItem and which has the same (number or length) value.
    let new_item = L::copy_if_not_detached(this, vm, new_item);

    // 3. If index is greater than the length of the list, then set index to be the list length.
    // 4. Insert newItem into the list at index index.
    {
        let mut items = this.list().items.borrow_mut(vm);
        let index = (index as usize).min(items.len());
        items.insert(index, new_item.clone());
    }

    // 5. Attach newItem to the list interface object.
    L::attach(this, vm, &new_item);

    // 6. If the list reflects an attribute, or represents the base value of an object that reflects an attribute, then
    //    reserialize the reflected attribute.
    reserialize_reflected_attribute(this, vm);

    // 7. Return newItem.
    Ok(new_item)
}

// https://svgwg.org/svg2-draft/types.html#__svg__SVGNameList__replaceItem
pub(crate) fn replace_item<L: SVGListInterface>(
    this: &Ref<L>,
    vm: &Vm,
    new_item: L::Item,
    index: u32,
) -> WebIdlResult<L::Item> {
    // 1. If the list is read only, then throw a NoModificationAllowedError.
    ensure_not_read_only(this)?;

    // 2. If index is greater than or equal to the length of the list, then throw an IndexSizeError.
    if index as usize >= this.list().items.borrow().len() {
        return Err(index_size_error());
    }

    // 3. If newItem is an object type, and newItem is not a detached object, then set newItem to be a newly created
    //    object of the same type as newItem and which has the same (number or length) value.
    let new_item = L::copy_if_not_detached(this, vm, new_item);

    // 4. Detach the element in the list at index index.
    // 5. Replace the element in the list at index index with newItem.
    let old_item = core::mem::replace(&mut this.list().items.borrow_mut(vm)[index as usize], new_item.clone());
    L::detach(vm, &old_item);

    // 6. Attach newItem to the list interface object.
    L::attach(this, vm, &new_item);

    // 7. If the list reflects an attribute, or represents the base value of an object that reflects an attribute, then
    //    reserialize the reflected attribute.
    reserialize_reflected_attribute(this, vm);

    // 8. Return newItem.
    Ok(new_item)
}

// https://svgwg.org/svg2-draft/types.html#__svg__SVGNameList__removeItem
pub(crate) fn remove_item<L: SVGListInterface>(this: &Ref<L>, vm: &Vm, index: u32) -> WebIdlResult<L::Item> {
    // 1. If the list is read only, then throw a NoModificationAllowedError.
    ensure_not_read_only(this)?;

    // 2. If index is greater than or equal to the length of the list, then throw an IndexSizeError with code.
    if index as usize >= this.list().items.borrow().len() {
        return Err(index_size_error());
    }

    // 3. Let item be the list element at index index.
    // 4. Detach item.
    // 5. Remove the list element at index index.
    let item = this.list().items.borrow_mut(vm).remove(index as usize);
    L::detach(vm, &item);

    // AD-HOC: The spec does not reserialize the reflected attribute here, which would leave the attribute out of sync
    //         with the list.
    reserialize_reflected_attribute(this, vm);

    // 6. Return item.
    Ok(item)
}

// https://svgwg.org/svg2-draft/types.html#__svg__SVGNameList__appendItem
pub(crate) fn append_item<L: SVGListInterface>(this: &Ref<L>, vm: &Vm, new_item: L::Item) -> WebIdlResult<L::Item> {
    // 1. If the list is read only, then throw a NoModificationAllowedError.
    ensure_not_read_only(this)?;

    // 2. If newItem is an object type, and newItem is not a detached object, then set newItem to be a newly created
    //    object of the same type as newItem and which has the same (number or length) value.
    let new_item = L::copy_if_not_detached(this, vm, new_item);

    // 3. Let index be the length of the list.
    // AD-HOC: No, this is unused.

    // 4. Append newItem to the end of the list.
    this.list().items.borrow_mut(vm).push(new_item.clone());

    // 5. Attach newItem to the list interface object.
    L::attach(this, vm, &new_item);

    // 6. If the list reflects an attribute, or represents the base value of an object that reflects an attribute, then
    //    reserialize the reflected attribute.
    reserialize_reflected_attribute(this, vm);

    // 7. Return newItem.
    Ok(new_item)
}

/// The members of a list interface, https://svgwg.org/svg2-draft/types.html#TermListInterface, whose indexed property
/// setter replaces the item at the index, as the C++ bindings had it.
macro_rules! svg_list_members {
    ($item:ty) => {
        // https://svgwg.org/svg2-draft/types.html#__svg__SVGNameList__length
        pub(crate) fn length(
            &self,
            _: &crate::bindings::world::BrandedCallContext<'_>,
        ) -> crate::bindings::WebIdlResult<u32> {
            Ok(crate::svg::svg_list::length(self))
        }

        // https://svgwg.org/svg2-draft/types.html#__svg__SVGNameList__length
        pub(crate) fn number_of_items(
            &self,
            _: &crate::bindings::world::BrandedCallContext<'_>,
        ) -> crate::bindings::WebIdlResult<u32> {
            Ok(crate::svg::svg_list::length(self))
        }

        pub(crate) fn clear(
            this: &crate::bindings::interface::Ref<Self>,
            cx: &crate::bindings::world::BrandedCallContext<'_>,
        ) -> crate::bindings::WebIdlResult<()> {
            crate::svg::svg_list::clear(this, cx.vm())
        }

        pub(crate) fn initialize(
            this: &crate::bindings::interface::Ref<Self>,
            cx: &crate::bindings::world::BrandedCallContext<'_>,
            new_item: $item,
        ) -> crate::bindings::WebIdlResult<$item> {
            crate::svg::svg_list::initialize(this, cx.vm(), new_item)
        }

        pub(crate) fn get_item(
            &self,
            _: &crate::bindings::world::BrandedCallContext<'_>,
            index: u32,
        ) -> crate::bindings::WebIdlResult<$item> {
            crate::svg::svg_list::get_item(self, index)
        }

        pub(crate) fn insert_item_before(
            this: &crate::bindings::interface::Ref<Self>,
            cx: &crate::bindings::world::BrandedCallContext<'_>,
            new_item: $item,
            index: u32,
        ) -> crate::bindings::WebIdlResult<$item> {
            crate::svg::svg_list::insert_item_before(this, cx.vm(), new_item, index)
        }

        pub(crate) fn replace_item(
            this: &crate::bindings::interface::Ref<Self>,
            cx: &crate::bindings::world::BrandedCallContext<'_>,
            new_item: $item,
            index: u32,
        ) -> crate::bindings::WebIdlResult<$item> {
            crate::svg::svg_list::replace_item(this, cx.vm(), new_item, index)
        }

        pub(crate) fn remove_item(
            this: &crate::bindings::interface::Ref<Self>,
            cx: &crate::bindings::world::BrandedCallContext<'_>,
            index: u32,
        ) -> crate::bindings::WebIdlResult<$item> {
            crate::svg::svg_list::remove_item(this, cx.vm(), index)
        }

        pub(crate) fn append_item(
            this: &crate::bindings::interface::Ref<Self>,
            cx: &crate::bindings::world::BrandedCallContext<'_>,
            new_item: $item,
        ) -> crate::bindings::WebIdlResult<$item> {
            crate::svg::svg_list::append_item(this, cx.vm(), new_item)
        }

        pub(crate) fn set_value_of_new_indexed_property(
            this: &crate::bindings::interface::Ref<Self>,
            cx: &crate::bindings::world::BrandedCallContext<'_>,
            index: u32,
            new_item: $item,
        ) -> crate::bindings::WebIdlResult<()> {
            crate::svg::svg_list::replace_item(this, cx.vm(), new_item, index).map(|_| ())
        }

        pub(crate) fn set_value_of_existing_indexed_property(
            this: &crate::bindings::interface::Ref<Self>,
            cx: &crate::bindings::world::BrandedCallContext<'_>,
            index: u32,
            new_item: $item,
        ) -> crate::bindings::WebIdlResult<()> {
            crate::svg::svg_list::replace_item(this, cx.vm(), new_item, index).map(|_| ())
        }
    };
}

pub(crate) use svg_list_members;
