/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The [HTMLConstructor] steps of the interfaces of the HTML elements, which are implemented in C++:
//! https://html.spec.whatwg.org/multipage/dom.html#htmlconstructor. The generated bindings of each interface give the
//! steps what they need of the interface, and C++ runs the steps that only change the state of the new element.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{ErrorKind, Gc, Object, RawNativeFunctionResult, ThrowCompletionOr, Value, Vm, object_from_abi};

use crate::bindings::custom_element_prototype::remember_custom_element_definition_prototype;
use crate::bindings::global_object::realm_window_associated_document;
use crate::bindings::interface::{InterfaceCell, prototype_from_new_target, set_prototype_from_new_target};
use crate::bindings::wrapper::{set_prototype_of_main_world_wrapper, wrap_wrappable_in_realm};
use crate::dom::document_or_shadow_root::{NodeObject, web_dom_node_object};
use crate::html::custom_element_algorithms::take_active_custom_element_constructor_registry;
use crate::html::custom_element_registry::CustomElementRegistry;

/// What the [HTMLConstructor] steps of an interface need of it, as the HTMLConstructorInterface of
/// Libraries/LibWeb/HTML/CustomElements/CustomElementAlgorithms.h has it.
#[repr(C)]
pub struct HtmlConstructorInterface {
    /// The name of the interface, in ASCII.
    name: *const u8,
    name_length: usize,
    /// The Web::Bindings::InterfaceName of the interface.
    interface_name: u16,
    /// A new element of the interface in the document, whose namespace is the HTML namespace, whose namespace prefix is
    /// null and whose local name is the raw AK::Utf16FlyString `local_name`.
    create_element: unsafe extern "C" fn(document: *mut c_void, local_name: usize) -> *mut c_void,
    /// Whether the raw AK::Utf16FlyString `local_name` is a local name of an element that uses the interface as its
    /// element interface.
    is_valid_local_name: unsafe extern "C" fn(local_name: usize) -> bool,
}

impl HtmlConstructorInterface {
    fn name(&self) -> &[u8] {
        // SAFETY: The generated bindings give the name and its length.
        unsafe { ak::slice_from_raw_parts(self.name, self.name_length) }
    }
}

unsafe extern "C" {
    /// Steps 9.6 to 9.9 of the HTMLConstructor steps: sets the custom element registry of the element to the registry,
    /// its custom element state to "custom", its custom element definition to the definition, and its is value to the
    /// name of the definition if `has_is_value` is true, or else to null.
    fn web_html_finish_html_constructor(
        element: *mut c_void,
        registry: *mut c_void,
        definition: *mut c_void,
        has_is_value: bool,
    );
}

fn throw_type_error<T>(vm: &Vm, message: &str) -> ThrowCompletionOr<T> {
    vm.throw_completion_with_utf16_message(ErrorKind::TypeError, Utf16String::from_ascii(message.as_bytes()))
}

/// The [[Construct]] steps of the interface object of an interface with an [HTMLConstructor], for NewTarget.
///
/// # Safety
///
/// `new_target` must be a live constructor, and the interface must be what the generated bindings of the interface
/// whose interface object runs the steps give.
pub(crate) unsafe fn construct_with_html_constructor(
    new_target: *mut c_void,
    interface: &HtmlConstructorInterface,
) -> RawNativeFunctionResult {
    // SAFETY: Guaranteed by the caller.
    let new_target = unsafe { object_from_abi(new_target.cast()) };
    RawNativeFunctionResult::from_completion(
        html_constructor(Vm::of_this_thread(), new_target, interface).map(Value::from_object),
    )
}

// https://html.spec.whatwg.org/multipage/dom.html#htmlconstructor
fn html_constructor(
    vm: &Vm,
    new_target: Gc<Object>,
    interface: &HtmlConstructorInterface,
) -> ThrowCompletionOr<Gc<Object>> {
    // NB: The interface object runs the steps in its own realm, the current realm.
    let realm = vm.current_realm().expect("a constructor runs in a realm");

    // 1. If NewTarget is equal to the active function object, then throw a TypeError.
    if vm
        .active_function_object()
        .is_some_and(|function| function.as_ptr().cast::<c_void>() == new_target.as_ptr().cast())
    {
        return throw_type_error(vm, "Cannot directly construct an HTML element, it must be inherited");
    }

    // 2. Let registry be null.
    // 3. If the surrounding agent's active custom element constructor map[NewTarget] exists:
    //    1. Set registry to the surrounding agent's active custom element constructor map[NewTarget].
    //    2. Remove the surrounding agent's active custom element constructor map[NewTarget].
    let registry = match take_active_custom_element_constructor_registry(new_target) {
        Some(registry) => registry.as_ptr(),
        // 4. Otherwise, set registry to current global object's associated Document's custom element registry.
        // SAFETY: The current global object is a Window, whose associated Document is live.
        None => unsafe {
            web_dom_node_object(
                realm_window_associated_document(realm),
                NodeObject::CustomElementRegistry,
            )
        },
    };

    // 5. Let definition be the item in registry's custom element definition set with constructor equal to NewTarget.
    //    If there is no such item, then throw a TypeError.
    // SAFETY: A registry is a live CustomElementRegistry.
    let definition = NonNull::new(registry.cast::<InterfaceCell>()).and_then(|registry| unsafe {
        registry
            .as_ref()
            .implementation::<CustomElementRegistry>()
            .definition_with_constructor(new_target)
    });
    let Some(definition) = definition else {
        return throw_type_error(
            vm,
            "There is no custom element definition assigned to the given constructor",
        );
    };

    // 6. Let isValue be null.
    // NB: isValue is null or definition's name, which has_is_value says.
    let mut has_is_value = false;

    // 7. If definition's local name is equal to definition's name (i.e., definition is for an autonomous custom element):
    let local_name = definition.local_name().raw_identity();
    if definition.local_name() == definition.name() {
        // 1. If the active function object is not HTMLElement, then throw a TypeError.
        if interface.name() != b"HTMLElement" {
            return throw_type_error(vm, "Autonomous custom elements can only inherit from HTMLElement");
        }
    }
    // 8. Otherwise (i.e., if definition is for a customized built-in element):
    else {
        // 1. Let valid local names be the list of local names for elements defined in this specification or in other
        //    applicable specifications that use the active function object as their element interface.
        // 2. If valid local names does not contain definition's local name, then throw a TypeError.
        // SAFETY: The local name is a live string.
        if !unsafe { (interface.is_valid_local_name)(local_name) } {
            let mut message: Vec<u16> = "Local name '".encode_utf16().collect();
            message.extend_from_slice(&definition.local_name().to_utf16());
            message.extend("' of customized built-in element is not a valid local name for ".encode_utf16());
            message.extend(interface.name().iter().map(|&byte| u16::from(byte)));
            return vm.throw_completion_with_utf16_message(ErrorKind::TypeError, Utf16String::from_utf16(&message));
        }

        // 3. Set isValue to definition's name.
        has_is_value = true;
    }

    // 9. If definition's construction stack is empty:
    if definition.last_entry_in_construction_stack().is_none() {
        // 1. Let element be the result of internally creating a new object implementing the interface to which the
        //    active function object corresponds, given the current Realm Record and NewTarget.
        // 2. Set element's node document to the current global object's associated Document.
        // 3. Set element's namespace to the HTML namespace.
        // 4. Set element's namespace prefix to null.
        // 5. Set element's local name to definition's local name.
        // SAFETY: The document and the local name are live, and C++ returns the live new element.
        let element =
            NonNull::new(unsafe { (interface.create_element)(realm_window_associated_document(realm), local_name) })
                .expect("C++ creates an element");
        // SAFETY: The element is a live Bindings::Wrappable.
        let wrapper = unsafe { wrap_wrappable_in_realm(vm, realm, element) };

        // https://webidl.spec.whatwg.org/#internally-create-a-new-object-implementing-the-interface
        set_prototype_from_new_target(vm, wrapper, new_target, interface.interface_name)?;

        // 6. Set element's custom element registry to registry.
        // 7. Set element's custom element state to "custom".
        // 8. Set element's custom element definition to definition.
        // 9. Set element's is value to isValue.
        // SAFETY: The element, the registry and the definition are live.
        unsafe {
            web_html_finish_html_constructor(element.as_ptr(), registry, definition.as_ptr().cast(), has_is_value);
        }

        // 10. Return element.
        return Ok(wrapper);
    }

    // 10. Let prototype be ? Get(NewTarget, "prototype").
    // 11. If Type(prototype) is not Object, then:
    //     1. Let realm be ? GetFunctionRealm(NewTarget).
    //     2. Set prototype to the interface prototype object of realm whose interface is the same as the interface of
    //        the active function object.
    let prototype = prototype_from_new_target(vm, new_target, interface.interface_name)?;

    // 12. Let element be the last entry in definition's construction stack.
    // NB: The prototype steps above can run script, which can change the stack.
    let last_entry = definition
        .last_entry_in_construction_stack()
        .expect("the construction stack is not empty");

    // 13. If element is an already constructed marker, then throw a TypeError.
    let Some(element) = last_entry else {
        return throw_type_error(vm, "Custom element has already been constructed");
    };

    // 14. Perform ? element.[[SetPrototypeOf]](prototype).
    let element = NonNull::new(element.as_ptr()).expect("an element is a cell");
    // SAFETY: The element is a live Bindings::Wrappable.
    let wrapper = unsafe { wrap_wrappable_in_realm(vm, realm, element) };
    // SAFETY: The definition is live.
    unsafe { remember_custom_element_definition_prototype(vm, definition.as_non_null().cast(), prototype) };
    wrapper.internal_set_prototype_of(vm, Some(prototype))?;
    // SAFETY: The element is a live Bindings::Wrappable.
    unsafe { set_prototype_of_main_world_wrapper(vm, element, prototype) }?;

    // 15. Replace the last entry in definition's construction stack with an already constructed marker.
    definition.replace_last_entry_in_construction_stack_with_already_constructed_marker(vm);

    // 16. Return element.
    Ok(wrapper)
}
