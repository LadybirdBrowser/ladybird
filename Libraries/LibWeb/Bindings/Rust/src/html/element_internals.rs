/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ElementInternals, https://html.spec.whatwg.org/multipage/custom-elements.html#the-elementinternals-interface

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashMap;

use ak::{Utf16String, Utf16StringUnits};
use libjs_rust::api::{Gc, MarkedVec, Object, Trace, Vm};
use libweb_rust::dom::bindings::{
    self as dom_bindings, FormValue, ReflectedAttribute as ContentAttribute, ShadowRootFlag, VALIDITY_BAD_INPUT,
    VALIDITY_CUSTOM_ERROR, VALIDITY_PATTERN_MISMATCH, VALIDITY_RANGE_OVERFLOW, VALIDITY_RANGE_UNDERFLOW,
    VALIDITY_STEP_MISMATCH, VALIDITY_TOO_LONG, VALIDITY_TOO_SHORT, VALIDITY_TYPE_MISMATCH, VALIDITY_VALUE_MISSING,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;
use libwebcommon_rust::infra::strings::{normalize_newlines, split_on_ascii_whitespace};

use super::custom_state_set::CustomStateSet;
use super::validity_state::ValidityState;
use crate::bindings::conversions::{CppInterface, UsvString};
use crate::bindings::cpp_cell::{CppCell, WeakCppCell};
use crate::bindings::dom_node::{DomNode, dom_exception};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::setlike::WorldEntries;
use crate::bindings::world::{BrandedCallContext, on_main_thread};
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::document_or_shadow_root::{NodeObject, node_object, states_set};
use crate::dom::node::node_of;
use crate::dom::node_list::NodeList;
use crate::file_api::file::File;
use crate::xhr::form_data::FormData;

/// https://html.spec.whatwg.org/multipage/custom-elements.html#validitystateflags
#[derive(Default)]
pub(crate) struct ValidityStateFlags {
    pub(crate) value_missing: bool,
    pub(crate) type_mismatch: bool,
    pub(crate) pattern_mismatch: bool,
    pub(crate) too_long: bool,
    pub(crate) too_short: bool,
    pub(crate) range_underflow: bool,
    pub(crate) range_overflow: bool,
    pub(crate) step_mismatch: bool,
    pub(crate) bad_input: bool,
    pub(crate) custom_error: bool,
}

impl ValidityStateFlags {
    /// The VALIDITY_* bits of libweb_rust of the flags that are true.
    fn bits(&self) -> u16 {
        [
            (self.value_missing, VALIDITY_VALUE_MISSING),
            (self.type_mismatch, VALIDITY_TYPE_MISMATCH),
            (self.pattern_mismatch, VALIDITY_PATTERN_MISMATCH),
            (self.too_long, VALIDITY_TOO_LONG),
            (self.too_short, VALIDITY_TOO_SHORT),
            (self.range_underflow, VALIDITY_RANGE_UNDERFLOW),
            (self.range_overflow, VALIDITY_RANGE_OVERFLOW),
            (self.step_mismatch, VALIDITY_STEP_MISMATCH),
            (self.bad_input, VALIDITY_BAD_INPUT),
            (self.custom_error, VALIDITY_CUSTOM_ERROR),
        ]
        .into_iter()
        .filter(|(value, _)| *value)
        .fold(0, |bits, (_, bit)| bits | bit)
    }
}

/// The union (File or USVString or FormData) of ElementInternals.idl, whose members the bindings convert.
pub(crate) enum FileOrUSVStringOrFormData {
    File(Ref<File>),
    USVString(UsvString),
    FormData(Ref<FormData>),
}

/// `value` if it is not a FormData object, or a clone of its entry list otherwise.
fn form_value(cx: &BrandedCallContext<'_>, value: Option<FileOrUSVStringOrFormData>) -> FormValue {
    let cell = |cell| NonNull::new(cell).expect("a cell is not null");
    match value {
        None => FormValue::Null,
        Some(FileOrUSVStringOrFormData::File(file)) => FormValue::File(cell(cell_into_abi(file))),
        Some(FileOrUSVStringOrFormData::USVString(string)) => FormValue::String(string.into_utf16_string()),
        Some(FileOrUSVStringOrFormData::FormData(form_data)) => {
            let clone = allocate(cx.vm(), |defer_gc| {
                FormData::new(defer_gc, form_data.entry_list().clone())
            });
            FormValue::Entries(cell(cell_into_abi(clone)))
        }
    }
}

/// The exception that the members of ElementInternals throw where the target element is not a form-associated custom
/// element.
fn not_a_form_associated_custom_element() -> Exception {
    dom_exception("NotSupportedError", "Element is not a form-associated custom element")
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#the-elementinternals-interface
#[derive(Trace)]
pub(crate) struct ElementInternals {
    /// https://html.spec.whatwg.org/multipage/custom-elements.html#internals-target
    target_element: DomNode,
    /// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#explicitly-set-attr-element
    #[gc(untraced = "the references are weak")]
    explicitly_set_attr_element: RefCell<HashMap<ContentAttribute, WeakCppCell>>,
    /// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#explicitly-set-attr-elements
    #[gc(untraced = "the references are weak")]
    explicitly_set_attr_elements: RefCell<HashMap<ContentAttribute, Vec<WeakCppCell>>>,
    /// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#cached-attr-associated-elements-object
    #[gc(untraced = "the references are weak")]
    cached_attr_associated_elements_object: RefCell<HashMap<ContentAttribute, WorldEntries<Object>>>,
}

impl Wrappable for ElementInternals {}

impl ElementInternals {
    pub(crate) fn create(vm: &Vm, target_element: DomNode) -> Ref<Self> {
        allocate(vm, |_| Self {
            target_element,
            explicitly_set_attr_element: RefCell::default(),
            explicitly_set_attr_elements: RefCell::default(),
            cached_attr_associated_elements_object: RefCell::default(),
        })
    }
}

fn weak_reference(vm: &Vm, element: DomNode) -> WeakCppCell {
    // SAFETY: A DomNode holds a live node.
    WeakCppCell::new(vm, &unsafe { CppCell::from_raw(element.as_ptr()) })
}

fn referenced_element(reference: &WeakCppCell) -> Option<DomNode> {
    // SAFETY: The weak reference only returns a live cell, that of an element.
    reference
        .get()
        .and_then(|cell| unsafe { DomNode::from_ptr(cell.as_ptr()) })
}

unsafe extern "C" {
    /// Returns a raw Utf16String that the caller takes, or zero if the entry does not exist.
    fn web_html_element_internal_content_attribute(element: *const NodeCell, name: usize) -> usize;

    /// Takes `value`, a raw Utf16String, or zero to remove the entry.
    fn web_html_element_set_internal_content_attribute(element: *const NodeCell, name: usize, value: usize);
}

// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflected-target
impl ElementInternals {
    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#get-the-element
    fn get_the_element(&self) -> DomNode {
        // Return elementInternals's target element.
        self.target_element
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#get-the-content-attribute
    pub(crate) fn get_the_content_attribute(&self, name: ContentAttribute) -> Option<Utf16String> {
        // 1. If elementInternals's target element's internal content attribute map[the reflected content attribute name]
        //    does not exist, then return null.
        // 2. Return elementInternals's target element's internal content attribute map[the reflected content attribute
        //    name].
        // SAFETY: The target element is a live HTML element, and the name is interned for as long as the program runs.
        let value = unsafe { web_html_element_internal_content_attribute(self.target_element.cell(), name.raw()) };
        // SAFETY: A raw word other than zero is that of a string whose reference passes to the caller.
        (value != 0).then(|| unsafe { Utf16String::from_raw_owned(value) })
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#set-the-content-attribute
    pub(crate) fn set_the_content_attribute(&self, name: ContentAttribute, value: Utf16String) {
        // Set elementInternals's target element's internal content attribute map[the reflected content attribute name]
        // to value.
        // SAFETY: As above, and LibWeb takes the string.
        unsafe {
            web_html_element_set_internal_content_attribute(self.target_element.cell(), name.raw(), value.into_raw());
        }
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#delete-the-content-attribute
    pub(crate) fn delete_the_content_attribute(&self, name: ContentAttribute) {
        // Remove elementInternals's target element's internal content attribute map[the reflected content attribute
        // name].
        // SAFETY: As above.
        unsafe { web_html_element_set_internal_content_attribute(self.target_element.cell(), name.raw(), 0) };
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#explicitly-set-attr-element
    fn explicitly_set_attr_element(&self, name: ContentAttribute) -> Option<DomNode> {
        self.explicitly_set_attr_element
            .borrow()
            .get(&name)
            .and_then(referenced_element)
    }

    pub(crate) fn set_explicitly_set_attr_element(&self, vm: &Vm, name: ContentAttribute, element: Option<DomNode>) {
        let mut explicitly_set_attr_element = self.explicitly_set_attr_element.borrow_mut();
        match element {
            None => explicitly_set_attr_element.remove(&name),
            Some(element) => explicitly_set_attr_element.insert(name, weak_reference(vm, element)),
        };
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#explicitly-set-attr-elements
    pub(crate) fn set_explicitly_set_attr_elements(
        &self,
        vm: &Vm,
        name: ContentAttribute,
        elements: Option<&MarkedVec<'_, DomNode>>,
    ) {
        let elements = elements.map(|elements| {
            elements
                .values()
                .iter()
                .map(|element| weak_reference(vm, *element))
                .collect()
        });
        let mut explicitly_set_attr_elements = self.explicitly_set_attr_elements.borrow_mut();
        match elements {
            None => explicitly_set_attr_elements.remove(&name),
            Some(elements) => explicitly_set_attr_elements.insert(name, elements),
        };
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#cached-attr-associated-elements-object
    pub(crate) fn cached_attr_associated_elements_object(
        &self,
        cx: &BrandedCallContext<'_>,
        name: ContentAttribute,
    ) -> Option<Gc<Object>> {
        self.cached_attr_associated_elements_object.borrow().get(&name)?.get(cx)
    }

    pub(crate) fn set_cached_attr_associated_elements_object(
        &self,
        cx: &BrandedCallContext<'_>,
        name: ContentAttribute,
        elements: Option<Gc<Object>>,
    ) {
        self.cached_attr_associated_elements_object
            .borrow_mut()
            .entry(name)
            .or_default()
            .set(cx, elements);
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#attr-associated-element
    pub(crate) fn get_the_attr_associated_element(&self, vm: &Vm, name: ContentAttribute) -> Option<DomNode> {
        // 1. Let element be the result of running reflectedTarget's get the element.
        let element = self.get_the_element();

        // 2. Let contentAttributeValue be the result of running reflectedTarget's get the content attribute.
        let content_attribute_value = self.get_the_content_attribute(name);

        // 3. If reflectedTarget's explicitly set attr-element is not null:
        if let Some(explicitly_set_attr_element) = self.explicitly_set_attr_element(name) {
            // 1. If reflectedTarget's explicitly set attr-element is a descendant of any of element's shadow-including
            //    ancestors, then return reflectedTarget's explicitly set attr-element.
            if dom_bindings::is_descendant_of_any_shadow_including_ancestor(
                on_main_thread(vm),
                explicitly_set_attr_element.cell(),
                element.cell(),
            ) {
                return Some(explicitly_set_attr_element);
            }

            // 2. Return null.
            return None;
        }

        // 4. Otherwise, if contentAttributeValue is not null, return the first element candidate, in tree order, that
        //    meets the following criteria:
        //     * candidate's root is the same as element's root;
        //     * candidate's ID is contentAttributeValue; and
        //     * candidate implements T.
        //    If no such element exists, then return null.
        // 5. Return null.
        first_element_with_id_in_the_same_tree(vm, element, content_attribute_value?.as_units())
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#attr-associated-elements
    pub(crate) fn get_the_attr_associated_elements<'vm>(
        &self,
        vm: &'vm Vm,
        name: ContentAttribute,
    ) -> Option<MarkedVec<'vm, DomNode>> {
        // 1. Let elements be an empty list.
        let elements = MarkedVec::new(vm);

        // 2. Let element be the result of running reflectedTarget's get the element.
        let element = self.get_the_element();

        // 3. If reflectedTarget's explicitly set attr-elements is not null:
        if let Some(explicitly_set_attr_elements) = self.explicitly_set_attr_elements.borrow().get(&name) {
            // 1. For each attrElement in reflectedTarget's explicitly set attr-elements:
            for attr_element in explicitly_set_attr_elements {
                // 1. If attrElement is not a descendant of any of element's shadow-including ancestors, then continue.
                let Some(attr_element) = referenced_element(attr_element) else {
                    continue;
                };
                if !dom_bindings::is_descendant_of_any_shadow_including_ancestor(
                    on_main_thread(vm),
                    attr_element.cell(),
                    element.cell(),
                ) {
                    continue;
                }

                // 2. Append attrElement to elements.
                elements.push(attr_element);
            }
        }
        // 4. Otherwise:
        else {
            // 1. Let contentAttributeValue be the result of running reflectedTarget's get the content attribute.
            // 2. If contentAttributeValue is null, then return null.
            let content_attribute_value = self.get_the_content_attribute(name)?;

            // 3. Let tokens be contentAttributeValue, split on ASCII whitespace.
            // 4. For each id of tokens:
            for id in split_on_ascii_whitespace(content_attribute_value.as_units()) {
                // 1. Let candidate be the first element, in tree order, that meets the following criteria:
                //     * candidate's root is the same as element's root;
                //     * candidate's ID is id; and
                //     * candidate implements T.
                //    If no such element exists, then continue.
                let Some(candidate) = first_element_with_id_in_the_same_tree(vm, element, id) else {
                    continue;
                };

                // 2. Append candidate to elements.
                elements.push(candidate);
            }
        }

        // 5. Return elements.
        Some(elements)
    }
}

fn first_element_with_id_in_the_same_tree(vm: &Vm, element: DomNode, id: Utf16StringUnits<'_>) -> Option<DomNode> {
    // SAFETY: The caller holds the element in a DomNode, which keeps it alive.
    unsafe { dom_bindings::first_element_with_id_in_the_same_tree(on_main_thread(vm), element.cell(), id) }.map(node_of)
}

/// # Safety
///
/// `internals` must be the live cell of an ElementInternals, and `content_attribute` the raw word of an interned name.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_element_internals_attr_associated_element(
    internals: *mut c_void,
    content_attribute: usize,
) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let (internals, name) = unsafe {
        (
            InterfaceCell::from_raw(internals),
            ContentAttribute::from_raw(content_attribute),
        )
    };
    internals
        .implementation::<ElementInternals>()
        .get_the_attr_associated_element(internals.vm(), name)
        .map_or(core::ptr::null_mut(), |element| element.as_ptr())
}

/// Returns whether the attr-associated elements are not null.
///
/// # Safety
///
/// As for `web_html_element_internals_attr_associated_element()`, and `append` must be callable with `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_element_internals_attr_associated_elements(
    internals: *mut c_void,
    content_attribute: usize,
    context: *mut c_void,
    append: unsafe extern "C" fn(context: *mut c_void, element: *mut c_void),
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (internals, name) = unsafe {
        (
            InterfaceCell::from_raw(internals),
            ContentAttribute::from_raw(content_attribute),
        )
    };
    let Some(elements) = internals
        .implementation::<ElementInternals>()
        .get_the_attr_associated_elements(internals.vm(), name)
    else {
        return false;
    };
    for element in elements.values().iter() {
        // SAFETY: Guaranteed by the caller.
        unsafe { append(context, element.as_ptr()) };
    }
    true
}

impl ElementInternals {
    /// The target element of `this`, or the "NotSupportedError" DOMException where it is not a form-associated custom
    /// element.
    #[inline(always)]
    fn form_associated_custom_target_element(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
        let element = self.target_element;
        if !dom_bindings::is_form_associated_custom_element(cx, element.cell()) {
            return Err(not_a_form_associated_custom_element());
        }
        Ok(element)
    }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#dom-elementinternals-shadowroot
    pub(crate) fn shadow_root(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
        // 1. Let target be this's target element.
        let target = self.target_element;

        // 2. If target is not a shadow host, then return null.
        // 3. Let shadow be target's shadow root.
        // SAFETY: Reading the flag of the shadow root calls into no C++, and the shadow root is wrapped after it.
        let shadow = unsafe { dom_bindings::shadow_root(cx, target.cell()) };
        let Some(shadow) = shadow else {
            return Ok(None);
        };

        // 4. If shadow's available to element internals is false, then return null.
        // SAFETY: As above.
        if !unsafe { dom_bindings::shadow_root_flag(shadow, ShadowRootFlag::AvailableToElementInternals) } {
            return Ok(None);
        }

        // 5. Return shadow.
        Ok(Some(node_of(shadow)))
    }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#dom-elementinternals-setformvalue
    pub(crate) fn set_form_value(
        &self,
        cx: &BrandedCallContext<'_>,
        value: Option<FileOrUSVStringOrFormData>,
        state: Option<Option<FileOrUSVStringOrFormData>>,
    ) -> WebIdlResult<()> {
        // 1. Let element be this's target element.
        // 2. If element is not a form-associated custom element, then throw a "NotSupportedError" DOMException.
        let element = self.form_associated_custom_target_element(cx)?;

        // 3. Set element's submission value to value if value is not a FormData object, or to a clone of value's entry
        //    list otherwise.
        let submission_value = form_value(cx, value);
        dom_bindings::set_face_submission_value(cx, element.cell(), submission_value.clone());

        match state {
            // 4. If the state argument of the function is omitted, set element's state to its submission value.
            None => dom_bindings::set_face_state(cx, element.cell(), submission_value),

            // 5. Otherwise, if state is a FormData object, set element's state to a clone of state's entry list.
            // 6. Otherwise, set element's state to state.
            Some(state) => dom_bindings::set_face_state(cx, element.cell(), form_value(cx, state)),
        }
        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-elementinternals-form
    pub(crate) fn form(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
        // Form-associated custom elements don't have form IDL attribute. Instead, their ElementInternals object has a form
        // IDL attribute. On getting, it must throw a "NotSupportedError" DOMException if the target element is not a
        // form-associated custom element. Otherwise, it must return the element's form owner, or null if there isn't one.
        let element = self.form_associated_custom_target_element(cx)?;
        // SAFETY: The node is wrapped before anything calls into C++.
        Ok(unsafe { dom_bindings::form_associated_element_form(cx, element.cell()) }.map(node_of))
    }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#dom-elementinternals-setvalidity
    pub(crate) fn set_validity(
        &self,
        cx: &BrandedCallContext<'_>,
        flags: ValidityStateFlags,
        message: Option<Utf16String>,
        anchor: Option<CppInterface>,
    ) -> WebIdlResult<()> {
        // 1. Let element be this's target element.
        // 2. If element is not a form-associated custom element, then throw a "NotSupportedError" DOMException.
        let element = self.form_associated_custom_target_element(cx)?;

        // 3. If message is not given, then set it to the empty string.
        let message = message.unwrap_or_default();

        // 4. If flags contains one or more true values and message is the empty string, then throw a TypeError.
        let flags = flags.bits();
        if flags != 0 && message.is_empty() {
            return Err(Exception::type_error("Invalid flag(s) and empty message"));
        }

        // 5. Set message to the result of normalizing newlines given message.
        let message = normalize_newlines(&message.to_utf16());

        // 6. For each entry flag → value of flags, set element's validity flag with the name flag to value.
        dom_bindings::set_face_validity_flags(cx, element.cell(), flags);

        // 7. Set element's validation message to the empty string if all of element's validity flags are false; otherwise
        //    to message.
        let validation_message = if flags == 0 { Utf16String::default() } else { message };
        dom_bindings::set_face_validation_message(cx, element.cell(), validation_message.clone());

        // 8. If element's customError validity flag is true, then set element's custom validity error message to element's
        //    validation message. Otherwise, set element's custom validity error message to the empty string.
        let custom_validity_error_message = if flags & VALIDITY_CUSTOM_ERROR != 0 {
            validation_message
        } else {
            Utf16String::default()
        };
        dom_bindings::set_custom_validity_error_message(cx, element.cell(), custom_validity_error_message);

        // AD-HOC: Updating the validity flags changes which validity pseudo-classes match.
        dom_bindings::invalidate_style_after_validity_change(cx, element.cell());

        // 9. If anchor is not given, then set it to element.
        let anchor = anchor.map_or(element, |anchor| {
            DomNode::of_wrapper(&anchor.wrapper(), NodeClassId::HTMLElement)
                .expect("the bindings converted the value to an HTMLElement")
        });

        // 10. Otherwise, if anchor is not a shadow-including inclusive descendant of element, then throw a
        //     "NotFoundError" DOMException.
        if !dom_bindings::is_shadow_including_inclusive_ancestor_of(cx, element.cell(), anchor.cell()) {
            return Err(dom_exception(
                "NotFoundError",
                "Anchor is not a shadow-including descendant of element",
            ));
        }

        // 11. Set element's validation anchor to anchor.
        dom_bindings::set_face_validation_anchor(cx, element.cell(), anchor.cell());
        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-elementinternals-willvalidate
    pub(crate) fn will_validate(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The willValidate attribute of ElementInternals interface, on getting, must throw a "NotSupportedError"
        // DOMException if the target element is not a form-associated custom element. Otherwise, it must return true if
        // the target element is a candidate for constraint validation, and false otherwise.
        let element = self.form_associated_custom_target_element(cx)?;
        Ok(dom_bindings::constraint_validation_will_validate(cx, element.cell()))
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-elementinternals-validity
    pub(crate) fn validity(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<ValidityState>> {
        // The validity attribute of ElementInternals interface, on getting, must throw a "NotSupportedError" DOMException
        // if the target element is not a form-associated custom element. Otherwise, it must return a ValidityState object
        // that represents the validity states of the target element. This object is live.
        let element = self.form_associated_custom_target_element(cx)?;
        Ok(ValidityState::create(cx.vm(), element))
    }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#dom-elementinternals-validationmessage
    pub(crate) fn validation_message(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // 1. Let element be this's target element.
        // 2. If element is not a form-associated custom element, then throw a "NotSupportedError" DOMException.
        let element = self.form_associated_custom_target_element(cx)?;

        // 3. Return element's validation message.
        Ok(dom_bindings::face_validation_message(cx, element.cell()))
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-elementinternals-checkvalidity
    pub(crate) fn check_validity(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // 1. Let element be this ElementInternals's target element.
        // 2. If element is not a form-associated custom element, then throw a "NotSupportedError" DOMException.
        let element = self.form_associated_custom_target_element(cx)?;

        // 3. Run the check validity steps on element.
        Ok(dom_bindings::constraint_validation_check_validity(cx, element.cell()))
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-elementinternals-reportvalidity
    pub(crate) fn report_validity(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // 1. Let element be this ElementInternals's target element.
        // 2. If element is not a form-associated custom element, then throw a "NotSupportedError" DOMException.
        let element = self.form_associated_custom_target_element(cx)?;

        // 3. Run the report validity steps on element.
        Ok(dom_bindings::constraint_validation_report_validity(cx, element.cell()))
    }

    // https://html.spec.whatwg.org/multipage/forms.html#dom-elementinternals-labels
    pub(crate) fn labels(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<NodeList>> {
        // Form-associated custom elements don't have a labels IDL attribute. Instead, their ElementInternals object has a
        // labels IDL attribute. On getting, it must throw a "NotSupportedError" DOMException if the target element is not a
        // form-associated custom element. Otherwise, it must return that NodeList object, and that same value must always
        // be returned.
        let element = self.form_associated_custom_target_element(cx)?;
        Ok(node_object(&element, NodeObject::Labels).expect("a form-associated custom element is labelable"))
    }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#dom-elementinternals-states
    pub(crate) fn states(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<CustomStateSet>> {
        // The states getter steps are to return this's target element's states set.
        Ok(states_set(&self.target_element, cx))
    }
}
