/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Upgrading an element, https://html.spec.whatwg.org/multipage/custom-elements.html#concept-upgrade-an-element, and
//! constructing an autonomous custom element while creating an element,
//! https://dom.spec.whatwg.org/#concept-create-element: the steps that run the custom element constructor. The
//! steps that only change the state of the elements are in Rust/src/html/custom_element_algorithms.rs.

use core::cell::OnceCell;
use core::ffi::c_void;
use core::mem::ManuallyDrop;
use core::ptr::NonNull;

use libjs_rust::api::{Gc, GcRefCell, Object, Realm, Root, Throw, ThrowCompletionOr, Trace, Value, Vm, same_value};
use libweb_rust::dom::bindings::{self as dom_bindings, AutonomousCustomElementError};
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::html::custom_element_registry::{RawCustomElementDefinition, RawCustomElementRegistry};

use crate::bindings::Exception;
use crate::bindings::callback::CallbackFunction;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_node::{DomNode, wrap_wrappable};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::report_an_exception_to_global_object;
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::promise::exception_value;
use crate::bindings::world;
use crate::bindings::world::on_main_thread;
use crate::bindings::world::with_call_context;
use crate::html::custom_element_registry::{CustomElementDefinition, definition_from_abi};
use crate::html::environments::run_in_realm_if_isolated;

unsafe extern "C" {
    /// The relevant settings object of the document.
    fn web_html_document_relevant_settings_object(document: *mut c_void) -> *mut c_void;

    /// The node document of the node.
    fn web_html_node_document(node: *mut c_void) -> *mut c_void;
}

/// An entry of the active custom element constructor map: a constructor and its CustomElementRegistry, if any.
#[derive(Trace)]
struct ActiveCustomElementConstructor {
    constructor: CallbackFunction,
    registry: Option<CppCell>,
}

thread_local! {
    // https://html.spec.whatwg.org/multipage/custom-elements.html#active-custom-element-constructor-map
    // Each similar-origin window agent has an associated active custom element constructor map, which is a map of
    // constructors to CustomElementRegistry objects.
    // NB: A thread runs the script of one similar-origin window agent, the one of its VM. The root lives as long as the
    //     VM, which keeps its roots until it goes away.
    static ACTIVE_CUSTOM_ELEMENT_CONSTRUCTOR_MAP: OnceCell<ManuallyDrop<Root<'static, GcRefCell<Vec<ActiveCustomElementConstructor>>>>> =
        const { OnceCell::new() };
}

fn with_active_custom_element_constructor_map<R>(
    vm: &'static Vm,
    steps: impl FnOnce(&GcRefCell<Vec<ActiveCustomElementConstructor>>) -> R,
) -> R {
    ACTIVE_CUSTOM_ELEMENT_CONSTRUCTOR_MAP.with(|map| {
        let root = map.get_or_init(|| ManuallyDrop::new(Root::new(vm, GcRefCell::new(Vec::new()))));
        steps(root.get())
    })
}

/// Sets the active custom element constructor map of the surrounding agent for the constructor to the registry, a
/// HTML::CustomElementRegistry, or removes the constructor from it where the registry is null. Returns what the map had
/// for the constructor before, for restore_active_custom_element_constructor().
fn set_active_custom_element_constructor(constructor: &CallbackFunction, registry: *mut c_void) -> Option<CppCell> {
    // SAFETY: The caller passes a live registry or null.
    let registry = NonNull::new(registry).map(|registry| unsafe { CppCell::from_raw(registry.as_ptr()) });
    replace_active_custom_element_constructor(constructor, registry)
}

/// Sets the active custom element constructor map of the surrounding agent for the constructor back to the registry it
/// had before set_active_custom_element_constructor() changed it, or removes the constructor from it where it had none.
fn restore_active_custom_element_constructor(constructor: &CallbackFunction, previous_registry: Option<CppCell>) {
    replace_active_custom_element_constructor(constructor, previous_registry);
}

fn replace_active_custom_element_constructor(
    constructor: &CallbackFunction,
    registry: Option<CppCell>,
) -> Option<CppCell> {
    let vm = Vm::of_this_thread();
    with_active_custom_element_constructor_map(vm, |map| {
        let mut map = map.borrow_mut(vm);
        let object = constructor.callback_object();
        let index = map
            .iter()
            .position(|entry| entry.constructor.callback_object() == object);
        match (index, registry) {
            (Some(index), Some(registry)) => map[index].registry.replace(registry),
            (Some(index), None) => map.remove(index).registry,
            (None, Some(registry)) => {
                map.push(ActiveCustomElementConstructor {
                    constructor: constructor.clone(),
                    registry: Some(registry),
                });
                None
            }
            (None, None) => None,
        }
    })
}

/// Step 3 of the HTMLConstructor steps, https://html.spec.whatwg.org/multipage/dom.html#htmlconstructor: the registry
/// that the active custom element constructor map of the surrounding agent has for NewTarget, a function object, if any.
pub(crate) fn active_custom_element_constructor_registry(new_target: Gc<Object>) -> Option<CppCell> {
    let vm = Vm::of_this_thread();
    with_active_custom_element_constructor_map(vm, |map| {
        map.borrow()
            .iter()
            .find(|entry| entry.constructor.callback_object() == new_target)
            .and_then(|entry| entry.registry.clone())
    })
}

fn cell_ptr<Class>(cell: &LentCppCell<Class>) -> *mut c_void {
    NonNull::from(cell).as_ptr().cast()
}

/// The realm of the relevant settings object of the document.
pub(crate) fn document_relevant_realm(document: *mut c_void) -> Gc<Realm> {
    // SAFETY: The caller passes a live document, whose relevant settings object is live.
    unsafe { CppEnvironmentSettingsObject::from_raw(web_html_document_relevant_settings_object(document)) }.realm()
}

/// A "NotSupportedError" DOMException with the message, created in the realm.
fn not_supported_error(vm: &Vm, realm: Gc<Realm>, message: &str) -> Throw {
    with_call_context(vm, realm, |cx| {
        Exception::Dom("NotSupportedError", ak::Utf16String::from_utf8(message)).throw(cx)
    })
}

/// The result of constructing the constructor of a custom element definition with no arguments, as script of the
/// world of the constructor sees it, https://webidl.spec.whatwg.org/#construct-a-callback-function
fn construct_with_no_arguments(vm: &Vm, constructor: &CallbackFunction) -> ThrowCompletionOr<Value> {
    with_call_context(vm, constructor.callback_realm(), |cx| {
        constructor
            .construct(cx, ())
            .map(world::Value::raw)
            .map_err(|exception| exception.throw(cx))
    })
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#concept-upgrade-an-element
fn upgrade_an_element(
    vm: &Vm,
    element: &LentCppCell<cpp_class::Element>,
    definition_ptr: *mut c_void,
    definition: &CustomElementDefinition,
) -> ThrowCompletionOr<()> {
    let cx = on_main_thread(vm);
    let element_ptr = cell_ptr(element);
    // SAFETY: An element is a live node.
    let element_node = unsafe { DomNode::from_ptr(element_ptr) }.expect("an element is a node");

    // 1. If element's custom element state is not "undefined" or "uncustomized", then return.
    // 2. Set element's custom element definition to definition.
    // 3. Set element's custom element state to "failed".
    // 4. For each attribute in element's attribute list, in order, enqueue a custom element callback reaction with
    //    element, callback name "attributeChangedCallback", and « attribute's local name, null, attribute's value,
    //    attribute's namespace ».
    // 5. If element is connected, then enqueue a custom element callback reaction with element, callback name
    //    "connectedCallback", and « ».
    // SAFETY: The definition is live.
    if !unsafe {
        dom_bindings::begin_upgrading_an_element(
            cx,
            element_node.cell(),
            RawCustomElementDefinition::from_raw(definition_ptr),
        )
    } {
        return Ok(());
    }

    // 6. Add element to the end of definition's construction stack.
    definition.push_onto_construction_stack(vm, CppCell::from_lent(element));

    // 7. Let C be definition's constructor.
    let constructor = definition.constructor();

    // 8. Let previousRegistry be the surrounding agent's active custom element constructor map[C] with default null.
    // 9. If element's custom element registry is null, then remove the surrounding agent's active custom element
    //    constructor map[C].
    // 10. Otherwise, set the surrounding agent's active custom element constructor map[C] to element's custom element
    //     registry.
    let registry = dom_bindings::custom_element_registry_of_element(cx, element_node.cell());
    let previous_registry = set_active_custom_element_constructor(constructor, registry.as_ptr());

    // 11. Run the following steps while catching any exceptions:
    let result = (|| {
        // 1. If definition's disable shadow is true and element's shadow root is non-null, then throw a
        //    "NotSupportedError" DOMException.
        if definition.disable_shadow() && dom_bindings::shadow_root(cx, element_node.cell()).is_some() {
            // SAFETY: The element is a live node.
            let realm = document_relevant_realm(unsafe { web_html_node_document(element_ptr) });
            return Err(not_supported_error(
                vm,
                realm,
                "Custom element definition disables shadow DOM and the custom element has a shadow root",
            ));
        }

        // 2. Set element's custom element state to "precustomized".
        dom_bindings::precustomize_an_element(cx, element_node.cell());

        let constructor_realm = constructor.callback_realm();
        // SAFETY: An element is a live wrappable.
        let element_wrapper = unsafe {
            with_call_context(vm, constructor_realm, |cx| {
                wrap_wrappable(cx, NonNull::from(element).cast())
            })
        };

        // 3. Let constructResult be the result of constructing C, with no arguments.
        let construct_result = construct_with_no_arguments(vm, constructor)?;

        // 4. If SameValue(constructResult, element) is false, then throw a TypeError.
        if !same_value(construct_result, Value::from_object(element_wrapper)) {
            return run_in_realm_if_isolated(vm, constructor_realm, || {
                vm.throw_completion_with_utf16_message(
                    libjs_rust::api::ErrorKind::TypeError,
                    ak::Utf16String::from_utf8(
                        "Constructing the custom element returned a different element from the custom element",
                    ),
                )
            });
        }

        Ok(())
    })();

    // Then, perform the following steps, regardless of whether the above steps threw an exception or not:
    // 1. If previousRegistry is null, then remove the surrounding agent's active custom element constructor map[C].
    // 2. Otherwise, set the surrounding agent's active custom element constructor map[C] to previousRegistry.
    restore_active_custom_element_constructor(constructor, previous_registry);

    // 2. Remove the last entry from the end of definition's construction stack.
    definition.pop_construction_stack(vm);

    // Finally, if the above steps threw an exception, then:
    if let Err(error) = result {
        // 1. Set element's custom element definition to null.
        // 2. Empty element's custom element reaction queue.
        dom_bindings::fail_to_upgrade_an_element(cx, element_node.cell());

        // 3. Rethrow the exception (thus terminating this algorithm).
        return Err(error);
    }

    // 10. If element is a form-associated custom element, then:
    //     1. Reset the form owner of element.
    //     2. If element is disabled, then enqueue a custom element callback reaction with element, callback name
    //        "formDisabledCallback", and « true ».
    // 11. Set element's custom element state to "custom".
    dom_bindings::finish_upgrading_an_element(cx, element_node.cell());

    Ok(())
}

/// Upgrades the element using the definition, https://html.spec.whatwg.org/multipage/custom-elements.html#concept-upgrade-an-element,
/// and if that throws an exception, reports it for the definition's constructor's corresponding JavaScript object's
/// associated realm's global object, as upgrading the element in an upgrade reaction and in creating an element both
/// do. Returns whether it threw.
///
/// # Safety
///
/// `definition` must be the live cell of a custom element definition.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_upgrade_an_element_and_report(
    element: &LentCppCell<cpp_class::Element>,
    definition: *mut c_void,
) -> bool {
    let vm = element.vm();
    // SAFETY: Guaranteed by the caller.
    let definition_ref = unsafe { definition_from_abi(definition) };
    let Err(error) = upgrade_an_element(vm, element, definition, definition_ref) else {
        return false;
    };
    report_an_exception_to_global_object(definition_ref.constructor().callback_realm(), error.value());
    true
}

/// Steps 5.1.3 of creating an element, https://dom.spec.whatwg.org/#concept-create-element, which construct an autonomous
/// custom element, and the steps that report what they throw for the definition's constructor's corresponding JavaScript
/// object's associated realm's global object. Returns the element, or null if the steps threw.
///
/// # Safety
///
/// `registry` must be null or a live CustomElementRegistry, and `definition` the live cell of a custom element
/// definition.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_construct_autonomous_custom_element_and_report(
    document: &LentCppCell<cpp_class::Document>,
    local_name: LentUtf16FlyString<'_>,
    prefix: Option<LentUtf16FlyString<'_>>,
    registry: *mut c_void,
    definition: *mut c_void,
) -> *mut c_void {
    let vm = document.vm();
    let document_ptr = cell_ptr(document);
    // SAFETY: Guaranteed by the caller.
    let definition = unsafe { definition_from_abi(definition) };

    // 1. Let C be definition’s constructor.
    let constructor = definition.constructor();

    // 2. Let previousRegistry be the surrounding agent’s active custom element constructor map[C] with default null.
    // 3. Set the surrounding agent’s active custom element constructor map[C] to registry.
    let previous_registry = set_active_custom_element_constructor(constructor, registry);

    // 4. Run these steps while catching any exceptions:
    let result = (|| -> ThrowCompletionOr<*mut c_void> {
        // 1. Set result to the result of constructing C, with no arguments.
        // NB: IDL does not currently convert the object for us, so we will have to do it here.
        let constructed_element = construct_with_no_arguments(vm, constructor)?;
        let Some(result) = constructed_element
            .is_object()
            .then(|| DomNode::of_wrapper(&constructed_element.as_object(), NodeClassId::HTMLElement))
            .flatten()
        else {
            return Err(Throw::new(exception_value(
                vm,
                document_relevant_realm(document_ptr),
                Exception::type_error("Custom element constructor must return an object that implements HTMLElement"),
            )));
        };

        // FIXME: 2. Assert: result’s custom element state and custom element definition are initialized.
        // 3. Assert: result’s namespace is the HTML namespace.
        // 4. If result’s attribute list is not empty, then throw a "NotSupportedError" DOMException.
        // 5. If result has children, then throw a "NotSupportedError" DOMException.
        // 6. If result’s parent is not null, then throw a "NotSupportedError" DOMException.
        // 7. If result’s node document is not document, then throw a "NotSupportedError" DOMException.
        // 8. If result’s local name is not equal to localName, then throw a "NotSupportedError" DOMException.
        // 9. Set result’s namespace prefix to prefix.
        // 10. Set result’s is value to null.
        // 11. Set result’s custom element registry to registry.
        // SAFETY: A document is a live node.
        let document_node = unsafe { DomNode::from_ptr(document_ptr) }.expect("a document is a node");
        // SAFETY: The caller passes a live registry or null.
        let finished = unsafe {
            dom_bindings::finish_constructing_an_autonomous_custom_element(
                on_main_thread(vm),
                result.cell(),
                document_node.cell(),
                &local_name.to_utf16_fly_string(),
                prefix.as_ref().map(LentUtf16FlyString::to_utf16_fly_string).as_ref(),
                RawCustomElementRegistry::from_raw(registry),
            )
        };
        let message = match finished {
            Ok(()) => return Ok(result.as_ptr()),
            Err(AutonomousCustomElementError::HasAttributes) => {
                "Synchronously created custom element cannot have attributes"
            }
            Err(AutonomousCustomElementError::HasChildren) => {
                "Synchronously created custom element cannot have children"
            }
            Err(AutonomousCustomElementError::HasParent) => "Synchronously created custom element cannot have a parent",
            Err(AutonomousCustomElementError::InOtherDocument) => {
                "Synchronously created custom element must be in the same document that element creation was invoked in"
            }
            Err(AutonomousCustomElementError::HasOtherLocalName) => {
                "Synchronously created custom element must have the same local name that element creation was invoked with"
            }
        };
        Err(not_supported_error(vm, document_relevant_realm(document_ptr), message))
    })();

    // 5. If previousRegistry is null, then remove the surrounding agent’s active custom element constructor map[C].
    // 6. Otherwise, set the surrounding agent’s active custom element constructor map[C] to previousRegistry.
    restore_active_custom_element_constructor(constructor, previous_registry);

    match result {
        Ok(result) => result,
        Err(error) => {
            // If any of these steps threw an exception, then:
            //     1. Report exception for definition’s constructor’s corresponding JavaScript object’s associated realm’s
            //        global object.
            report_an_exception_to_global_object(constructor.callback_realm(), error.value());
            core::ptr::null_mut()
        }
    }
}
