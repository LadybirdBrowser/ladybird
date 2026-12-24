/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The internal methods of platform objects, https://webidl.spec.whatwg.org/#es-platform-objects, as the hooks of the
//! host classes of their wrappers, which the generated bindings name.
//!
//! Wrappers of [Global] interfaces and of interfaces without special operations have the ordinary internal methods,
//! but preserve the wrapper once script gives it state of its own: a new own property, another prototype or
//! non-extensibility. A [Global] wrapper's prototype is immutable through its host class flags instead. Legacy
//! platform objects have the internal methods that WebIDL defines for them, and those that support indexed properties
//! also read them for [[Get]] directly. A DOMException wrapper is an ordinary wrapper that also exposes the error data
//! of its implementation object.

use core::ffi::c_void;
use core::mem::ManuallyDrop;
use core::ptr::NonNull;
use std::borrow::Cow;

use ak::Utf16FlyString;
use libjs_rust::api::{
    ErrorKind, ErrorType, Gc, HostObject, JS_HOST_CLASS_IMMUTABLE_PROTOTYPE, JS_HOST_CLASS_IS_PLATFORM_OBJECT,
    JS_HOST_CLASS_MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS, JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE,
    JS_HOST_CLASS_NOT_ELIGIBLE_FOR_OWN_PROPERTY_ENUMERATION_FAST_PATH, JS_HOST_CLASS_OBJECT,
    JS_HOST_CLASS_REQUIRES_SLOW_ADD_OWN_PROPERTY, JSCompletion, JSHostClass, JSHostObjectHooks, JSObject,
    JSPropertyDescriptor, JSPropertyKey, JSSetCacheMetadata, JSValue, JSValueSink, Must, Object, PrimitiveString,
    PropertyDescriptor, PropertyKey, PropertyLookupPhase, RawNativeFunctionResult, Realm, ThrowCompletionOr, Value, Vm,
    append_to_sink_of_hook, completion_into_abi, host_class_of, lookup_phase_lent_to_hook, object_from_abi,
    property_descriptor_for_hook, property_descriptor_lent_to_hook, property_key_lent_to_hook,
    set_cache_metadata_lent_to_hook, wrappable_of,
};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::dom_node::DomNode;
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::interface::define_to_string_tag;
use crate::bindings::realm_data::wrapper_world_of;
use crate::bindings::with_custom_element_reactions;
use crate::bindings::world::with_call_context;
use crate::bindings::world_boundary::verify_value_is_of_world_of_realm;
use crate::bindings::wrapper::{
    preserve_wrapper, preserve_wrapper_after_adding_an_own_property, web_bindings_preserve_identity_of_platform_object,
    wrap_wrappable_in_realm,
};
use crate::html::html_select_element::options_exception;
use crate::html::named_items::{document_named_item_value, form_named_item_value, window_named_item_value};
use crate::webidl::dom_exception::AnyDOMException;

/// Reads the value of an indexed property of a wrapper, if the index is a supported property index. The special
/// operations of the interfaces implemented in Rust are the entry points that the generated bindings define for them.
pub(crate) type IndexedPropertyGetter = unsafe fn(vm: &Vm, wrapper: Gc<Object>, index: u32) -> Option<Value>;
/// Reads the value of a named property, if the name, an AK::Utf16FlyString, is a supported property name.
pub(crate) type NamedPropertyGetter =
    unsafe extern "C" fn(wrapper: *mut c_void, name: usize, out_value: &mut JSValue) -> bool;
pub(crate) type IndexedPropertySetter =
    unsafe extern "C" fn(wrapper: *mut c_void, index: u32, value: JSValue) -> RawNativeFunctionResult;
pub(crate) type NamedPropertySetter =
    unsafe extern "C" fn(wrapper: *mut c_void, name: usize, value: JSValue) -> RawNativeFunctionResult;
/// Deletes a named property; its normal completion is false if the steps indicated that the deletion failed.
pub(crate) type NamedPropertyDeleter =
    unsafe extern "C" fn(wrapper: *mut c_void, name: usize) -> RawNativeFunctionResult;
/// Calls `append` with each supported property name, an AK::Utf16FlyString whose reference it transfers.
pub(crate) type SupportedPropertyNames =
    unsafe extern "C" fn(wrapper: *mut c_void, names: *mut c_void, append: unsafe extern "C" fn(*mut c_void, usize));
/// Whether the name, an AK::Utf16FlyString, is a supported property name.
pub(crate) type IsSupportedPropertyName = unsafe extern "C" fn(wrapper: *mut c_void, name: usize) -> bool;

/// What the internal methods of a legacy platform object need to know about the interfaces it implements, accumulated
/// over its interface's inheritance chain, which the generated bindings define for each such wrapper. A wrapper's host
/// class points at it through its user data, which is null for wrappers that are not legacy platform objects.
///
/// The functions perform the special operations of the interfaces on the wrapped implementation object. Each one comes
/// from the nearest interface in the chain that declares the operation, and is null if none does.
pub(crate) struct LegacyPlatformObjectInfo {
    pub(crate) supports_indexed_properties: bool,
    pub(crate) supports_named_properties: bool,
    pub(crate) has_indexed_property_setter: bool,
    pub(crate) has_named_property_setter: bool,
    pub(crate) has_named_property_deleter: bool,
    pub(crate) has_legacy_unenumerable_named_properties_interface_extended_attribute: bool,
    pub(crate) has_legacy_override_built_ins_interface_extended_attribute: bool,
    pub(crate) has_global_interface_extended_attribute: bool,
    pub(crate) indexed_property_setter_has_identifier: bool,
    pub(crate) named_property_setter_has_identifier: bool,
    pub(crate) named_property_deleter_has_identifier: bool,

    pub(crate) item_value: Option<IndexedPropertyGetter>,
    pub(crate) named_item_value: Option<NamedPropertyGetter>,

    // The steps to set the value of a new or an existing indexed property, for an indexed property setter declared
    // without an identifier, and the method steps of one declared with an identifier.
    pub(crate) set_value_of_new_indexed_property: Option<IndexedPropertySetter>,
    pub(crate) set_value_of_existing_indexed_property: Option<IndexedPropertySetter>,
    pub(crate) set_value_of_indexed_property: Option<IndexedPropertySetter>,

    // The same for the named property setter.
    pub(crate) set_value_of_new_named_property: Option<NamedPropertySetter>,
    pub(crate) set_value_of_existing_named_property: Option<NamedPropertySetter>,
    pub(crate) set_value_of_named_property: Option<NamedPropertySetter>,

    pub(crate) delete_value: Option<NamedPropertyDeleter>,

    pub(crate) supported_property_names: Option<SupportedPropertyNames>,
    pub(crate) is_supported_property_name: Option<IsSupportedPropertyName>,
}

impl LegacyPlatformObjectInfo {
    /// The information of an interface that declares none of the special operations, which the generated bindings
    /// fill in from.
    pub(crate) const NONE: Self = Self {
        supports_indexed_properties: false,
        supports_named_properties: false,
        has_indexed_property_setter: false,
        has_named_property_setter: false,
        has_named_property_deleter: false,
        has_legacy_unenumerable_named_properties_interface_extended_attribute: false,
        has_legacy_override_built_ins_interface_extended_attribute: false,
        has_global_interface_extended_attribute: false,
        indexed_property_setter_has_identifier: false,
        named_property_setter_has_identifier: false,
        named_property_deleter_has_identifier: false,
        item_value: None,
        named_item_value: None,
        set_value_of_new_indexed_property: None,
        set_value_of_existing_indexed_property: None,
        set_value_of_indexed_property: None,
        set_value_of_new_named_property: None,
        set_value_of_existing_named_property: None,
        set_value_of_named_property: None,
        delete_value: None,
        supported_property_names: None,
        is_supported_property_name: None,
    };
}

// SAFETY: The information is constant data that lives as long as the process, which no thread writes.
unsafe impl Sync for LegacyPlatformObjectInfo {}

/// The engine flags of every platform object's host class, but those of the interfaces implemented in Rust that have no
/// special operations and inherit from no interface implemented in C++.
pub(crate) const PLATFORM_OBJECT_HOST_CLASS_FLAGS: u32 = JS_HOST_CLASS_IS_PLATFORM_OBJECT
    | JS_HOST_CLASS_REQUIRES_SLOW_ADD_OWN_PROPERTY
    | JS_HOST_CLASS_NOT_ELIGIBLE_FOR_OWN_PROPERTY_ENUMERATION_FAST_PATH;

unsafe extern "C" {
    /// Calls `callback` with each supported property name of an implementation object of LibWeb's C++, given as its
    /// Bindings::Wrappable, which it lends as an AK::Utf16FlyString, until `callback` returns false. Returns whether it
    /// got through every name.
    fn web_bindings_wrappable_for_each_supported_property_name(
        wrappable: *mut c_void,
        context: *mut c_void,
        callback: unsafe extern "C" fn(*mut c_void, usize) -> bool,
    ) -> bool;

    /// Whether the name, an AK::Utf16FlyString, is a supported property name of an implementation object of LibWeb's
    /// C++, given as its Bindings::Wrappable.
    fn web_bindings_wrappable_is_supported_property_name(wrappable: *mut c_void, name: usize) -> bool;
}

/// The hooks of wrappers with the ordinary internal methods.
#[allow(non_upper_case_globals, reason = "the hooks keep the names that C++ gave them")]
pub(crate) static web_bindings_platform_object_hooks: JSHostObjectHooks = JSHostObjectHooks {
    get_prototype_of: None,
    set_prototype_of: Some(set_prototype_of),
    is_extensible: None,
    prevent_extensions: Some(prevent_extensions),
    get_own_property: None,
    define_own_property: Some(define_own_property),
    has_property: None,
    get: None,
    set: None,
    delete_property: None,
    own_property_keys: None,
    is_cacheable_for_inherited_property: None,
    error_data: None,
    get_indexed_value: None,
    has_own_index: None,
    first_possible_index_of: None,
    preserve_identity: Some(web_bindings_preserve_identity_of_platform_object),
};

/// The hooks of the wrappers of DOMExceptions.
#[allow(non_upper_case_globals, reason = "the hooks keep the names that C++ gave them")]
pub(crate) static web_bindings_dom_exception_wrapper_hooks: JSHostObjectHooks = JSHostObjectHooks {
    error_data: Some(dom_exception_error_data),
    ..web_bindings_platform_object_hooks
};

/// The error_data hook of DOMException wrappers.
unsafe extern "C" fn dom_exception_error_data(wrapper: *mut JSObject) -> *mut c_void {
    // SAFETY: The runtime lends the hook a live wrapper of its class.
    let wrapper = unsafe { object_from_abi(wrapper) };
    AnyDOMException::of_wrapper(wrapper).error_data().as_ptr().cast()
}

/// The hooks of the wrappers of [Global] interfaces, whose prototype their host class flags make immutable.
#[allow(non_upper_case_globals, reason = "the hooks keep the names that C++ gave them")]
pub(crate) static web_bindings_global_platform_object_hooks: JSHostObjectHooks = JSHostObjectHooks {
    set_prototype_of: None,
    ..web_bindings_platform_object_hooks
};

/// The hooks of the wrappers that are legacy platform objects.
#[allow(non_upper_case_globals, reason = "the hooks keep the names that C++ gave them")]
pub(crate) static web_bindings_legacy_platform_object_hooks: JSHostObjectHooks = JSHostObjectHooks {
    get_prototype_of: None,
    set_prototype_of: Some(set_prototype_of),
    is_extensible: None,
    prevent_extensions: Some(legacy_platform_object_prevent_extensions),
    get_own_property: Some(legacy_platform_object_get_own_property),
    define_own_property: Some(legacy_platform_object_define_own_property),
    has_property: None,
    get: None,
    set: Some(legacy_platform_object_set),
    delete_property: Some(legacy_platform_object_delete),
    own_property_keys: Some(legacy_platform_object_own_property_keys),
    is_cacheable_for_inherited_property: Some(legacy_platform_object_is_cacheable_for_inherited_property),
    error_data: None,
    get_indexed_value: None,
    has_own_index: None,
    first_possible_index_of: None,
    preserve_identity: Some(web_bindings_preserve_identity_of_platform_object),
};

/// The hooks of the wrappers that are legacy platform objects that support indexed properties.
#[allow(non_upper_case_globals, reason = "the hooks keep the names that C++ gave them")]
pub(crate) static web_bindings_indexed_legacy_platform_object_hooks: JSHostObjectHooks = JSHostObjectHooks {
    get_indexed_value: Some(indexed_legacy_platform_object_get_indexed_value),
    has_own_index: Some(indexed_legacy_platform_object_has_own_index),
    first_possible_index_of: Some(first_possible_index_of),
    ..web_bindings_legacy_platform_object_hooks
};

/// The wrapper that a hook runs on, and the VM.
///
/// # Safety
///
/// `wrapper` must be a live wrapper that the runtime lent the hook.
#[inline(always)]
pub(crate) unsafe fn wrapper_and_vm<'a>(wrapper: *mut JSObject) -> (Gc<Object>, &'a Vm) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        (
            object_from_abi(wrapper),
            vm_of_cell(wrapper.cast_const().cast::<c_void>()),
        )
    }
}

/// The LegacyPlatformObjectInfo of a wrapper whose host class has one.
#[inline(always)]
fn legacy_platform_object_info_of(wrapper: Gc<Object>) -> &'static LegacyPlatformObjectInfo {
    let host_class = host_class_of(&wrapper).expect("a wrapper is a host object");
    let info = host_class.user_data.cast::<LegacyPlatformObjectInfo>();
    assert!(
        !info.is_null(),
        "a legacy platform object has a LegacyPlatformObjectInfo"
    );
    // SAFETY: The user data of the host class of a legacy platform object is a static LegacyPlatformObjectInfo.
    unsafe { &*info }
}

/// The name of the class of the wrapper, for messages.
fn interface_name_of_wrapper(wrapper: Gc<Object>) -> String {
    let host_class = host_class_of(&wrapper).expect("a wrapper is a host object");
    // SAFETY: The name of a host class is a static string of the length.
    let name = unsafe { ak::slice_from_raw_parts(host_class.name.cast::<u8>(), host_class.name_length) };
    String::from_utf8_lossy(name).into_owned()
}

/// The wrapper's pointer, as the special operations take it.
#[inline(always)]
fn wrapper_into_abi(wrapper: Gc<Object>) -> *mut c_void {
    wrapper.as_ptr().cast::<c_void>()
}

/// The property name that a key stands for, which is a String. A string key lends its own fly string.
fn property_key_to_utf16_fly_string(property_key: &PropertyKey) -> Cow<'_, Utf16FlyString> {
    if property_key.is_string() {
        return Cow::Borrowed(property_key.as_string());
    }
    Cow::Owned(Utf16FlyString::from_utf16_string(&property_key.to_utf16_string()))
}

/// The generator only fills in the setters and the deleter of interfaces that declare them, and the legacy platform
/// object algorithms only invoke them on such interfaces.
#[inline(always)]
fn declared_special_operation<SpecialOperation>(special_operation: Option<SpecialOperation>) -> SpecialOperation {
    special_operation.expect("the interface declares the special operation")
}

/// The wrapper, in the realm of the given wrapper, of the Bindings::Wrappable that a special operation of an interface
/// implemented in C++ handed up.
fn wrap_property_value(vm: &Vm, wrapper: Gc<Object>, value: NonNull<c_void>) -> Value {
    // SAFETY: The special operation hands up a live Bindings::Wrappable.
    Value::from_object(unsafe { wrap_wrappable_in_realm(vm, wrapper.shape().realm(), value) })
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-item
/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-item
fn form_or_select_item(vm: &Vm, wrapper: Gc<Object>, index: u32) -> Option<NonNull<c_void>> {
    if let Some(form) = DomNode::of_wrapper(&wrapper, NodeClassId::HTMLFormElement) {
        // The supported property indices at any instant are the indices supported by the object returned by the elements
        // attribute at that instant.
        return with_call_context(vm, wrapper.shape().realm(), |cx| {
            dom_bindings::form_element_item(cx, form.cell(), index).map(|element| NonNull::from(element.cell()).cast())
        });
    }

    // The options collection is also mirrored on the HTMLSelectElement object. The supported property indices at any
    // instant are the indices supported by the object returned by the options attribute at that instant.
    let select = DomNode::of_wrapper(&wrapper, NodeClassId::HTMLSelectElement)?;
    with_call_context(vm, wrapper.shape().realm(), |cx| {
        dom_bindings::select_item(cx, select.cell(), index).map(|option| NonNull::from(option.cell()).cast())
    })
}

fn item_value(vm: &Vm, info: &LegacyPlatformObjectInfo, wrapper: Gc<Object>, index: u32) -> Option<Value> {
    let Some(getter) = info.item_value else {
        // NB: The indexed properties of a form element and of a select element are found here, as for no other
        //     interface implemented in C++.
        return form_or_select_item(vm, wrapper, index).map(|value| wrap_property_value(vm, wrapper, value));
    };
    // SAFETY: The hook supplies a live wrapper in this VM and the getter belongs to its interface.
    unsafe { getter(vm, wrapper, index) }
}

fn named_item_value(info: &LegacyPlatformObjectInfo, wrapper: Gc<Object>, name: &Utf16FlyString) -> Value {
    let Some(named_item_value) = info.named_item_value else {
        // NB: The named properties of a document and of a form element are found here, as for no other interface
        //     implemented in C++.
        if let Some(document) = DomNode::of_wrapper(&wrapper, NodeClassId::Document) {
            return document_named_item_value(wrapper.shape().realm(), document.cell(), name);
        }
        if let Some(form) = DomNode::of_wrapper(&wrapper, NodeClassId::HTMLFormElement) {
            return form_named_item_value(wrapper.shape().realm(), form, name);
        }
        return Value::UNDEFINED;
    };
    let mut value = Value::UNDEFINED.to_raw();
    // SAFETY: The wrapper and the name are live, and the getter writes the value if it returns true.
    if unsafe { named_item_value(wrapper_into_abi(wrapper), name.raw_identity(), &mut value) } {
        // SAFETY: The getter wrote a live value.
        return unsafe { Value::from_raw(value) };
    }
    Value::UNDEFINED
}

unsafe extern "C" fn append_supported_property_name(names: *mut c_void, name: usize) {
    // SAFETY: The names are the vector that supported_property_names() passes, and the name is a fly string whose
    //         reference the caller transfers.
    unsafe { (*names.cast::<Vec<Utf16FlyString>>()).push(Utf16FlyString::from_raw_owned(name)) };
}

/// The supported property names of a wrapper whose implementation is not an object of LibWeb's C++.
fn supported_property_names_of_non_wrappable(
    info: &LegacyPlatformObjectInfo,
    wrapper: Gc<Object>,
) -> Vec<Utf16FlyString> {
    let mut names = Vec::new();
    if let Some(supported_property_names) = info.supported_property_names {
        // SAFETY: The wrapper is live, and the names are a vector of fly strings.
        unsafe {
            supported_property_names(
                wrapper_into_abi(wrapper),
                (&raw mut names).cast::<c_void>(),
                append_supported_property_name,
            );
        }
    }
    names
}

unsafe extern "C" fn call_with_lent_supported_property_name(context: *mut c_void, name: usize) -> bool {
    // SAFETY: The context is the callback that for_each_supported_property_name() passes, and the caller lends a live
    //         fly string for the duration of the call, which the ManuallyDrop never releases.
    unsafe {
        let callback = &mut *context.cast::<&mut dyn FnMut(&Utf16FlyString) -> bool>();
        let name = ManuallyDrop::new(Utf16FlyString::from_raw_owned(name));
        callback(&name)
    }
}

/// Calls `callback` with each of the wrapper's supported property names, in order, until it returns false. The names
/// of an implementation object of LibWeb's C++ are lent from the list that it makes, without copying them.
fn for_each_supported_property_name(
    info: &LegacyPlatformObjectInfo,
    wrapper: Gc<Object>,
    mut callback: impl FnMut(&Utf16FlyString) -> bool,
) {
    // NB: libweb_rust works out the supported property names of a document.
    if let Some(document) = DomNode::of_wrapper(&wrapper, NodeClassId::Document) {
        let names = with_call_context(Vm::of_this_thread(), wrapper.shape().realm(), |cx| {
            dom_bindings::document_supported_property_names(cx, document.cell())
        });
        for name in &names {
            if !callback(name) {
                return;
            }
        }
        return;
    }
    if let Some(wrappable) = wrappable_of(&wrapper) {
        let mut callback: &mut dyn FnMut(&Utf16FlyString) -> bool = &mut callback;
        // SAFETY: The wrapper keeps its wrappable alive, and the context is the callback that
        //         call_with_lent_supported_property_name() expects.
        unsafe {
            web_bindings_wrappable_for_each_supported_property_name(
                wrappable.as_ptr(),
                (&raw mut callback).cast::<c_void>(),
                call_with_lent_supported_property_name,
            );
        }
        return;
    }
    for name in &supported_property_names_of_non_wrappable(info, wrapper) {
        if !callback(name) {
            return;
        }
    }
}

fn is_supported_property_name(info: &LegacyPlatformObjectInfo, wrapper: Gc<Object>, name: &Utf16FlyString) -> bool {
    if let Some(document) = DomNode::of_wrapper(&wrapper, NodeClassId::Document) {
        return with_call_context(Vm::of_this_thread(), wrapper.shape().realm(), |cx| {
            dom_bindings::document_is_supported_property_name(cx, document.cell(), name)
        });
    }
    if let Some(wrappable) = wrappable_of(&wrapper) {
        // SAFETY: The wrapper keeps its wrappable alive, and the name is live.
        return unsafe { web_bindings_wrappable_is_supported_property_name(wrappable.as_ptr(), name.raw_identity()) };
    }
    info.is_supported_property_name
        // SAFETY: The wrapper and the name are live.
        .is_some_and(|is_supported| unsafe { is_supported(wrapper_into_abi(wrapper), name.raw_identity()) })
}

fn is_supported_property_index(info: &LegacyPlatformObjectInfo, wrapper: Gc<Object>, index: u32) -> bool {
    // SAFETY: The wrapper is live.
    let vm = unsafe { vm_of_cell(wrapper.as_ptr().cast()) };
    let Some(getter) = info.item_value else {
        return form_or_select_item(vm, wrapper, index).is_some();
    };
    // SAFETY: The hook supplies a live wrapper in this VM and the getter belongs to its interface.
    unsafe { getter(vm, wrapper, index) }.is_some()
}

/// https://webidl.spec.whatwg.org/#dfn-named-property-visibility
/// A caller that took the name from the object's supported property names passes NameIsSupported::Yes, which skips
/// checking that again.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NameIsSupported {
    No,
    Yes,
}

/// https://webidl.spec.whatwg.org/#dfn-named-property-visibility
/// The wrapper must be a legacy platform object or the wrapper of a [Global] interface.
fn is_named_property_exposed_on_object(
    vm: &Vm,
    info: &LegacyPlatformObjectInfo,
    wrapper: Gc<Object>,
    property_key: &PropertyKey,
    name_is_supported: NameIsSupported,
) -> ThrowCompletionOr<bool> {
    // The spec doesn't say anything about the type of the property name here.
    // Numbers can be converted to a string, which is fine and what other engines do.
    // However, since a symbol cannot be converted to a string, it cannot be a supported property name. Return early if
    // it's a symbol.
    if property_key.is_symbol() {
        return Ok(false);
    }

    // OPTIMIZATION: A stored property on an ordinary prototype masks a named property independently of whether
    //               the name is supported. Check without invoking internal methods so that a collection's built-in
    //               properties do not need its named-property cache. Stop before exotic objects, preserving the
    //               order of their observable operations in the algorithm below.
    if !info.has_legacy_override_built_ins_interface_extended_attribute && property_key.is_string() {
        let mut prototype = wrapper.prototype();
        while let Some(object) = prototype {
            if !object.eligible_for_own_property_enumeration_fast_path() || object.is_ecmascript_function_object() {
                break;
            }
            if object.storage_has(property_key) {
                return Ok(false);
            }
            prototype = object.prototype();
        }
    }

    // 1. If P is not a supported property name of O, then return false.
    if name_is_supported == NameIsSupported::No
        && !is_supported_property_name(info, wrapper, &property_key_to_utf16_fly_string(property_key))
    {
        return Ok(false);
    }

    // 2. If O has an own property named P, then return false.
    // NOTE: This has to be done manually instead of using Object::has_own_property, as that would use the overridden
    //       internal_get_own_property.
    if wrapper.ordinary_get_own_property(vm, property_key).must().is_some() {
        return Ok(false);
    }

    // 3. If O implements an interface that has the [LegacyOverrideBuiltIns] extended attribute, then return true.
    if info.has_legacy_override_built_ins_interface_extended_attribute {
        return Ok(true);
    }

    // 4. Let prototype be O.[[GetPrototypeOf]]().
    let mut prototype = wrapper.internal_get_prototype_of(vm)?;

    // 5. While prototype is not null:
    while let Some(object) = prototype {
        // 1. If prototype is not a named properties object, and prototype has an own property named P, then return
        //    false.
        // NB: Window's is the only named properties object.
        let is_named_properties_object = host_class_of(&object)
            .is_some_and(|host_class| core::ptr::eq(host_class, &raw const WINDOW_PROPERTIES_HOST_CLASS));
        if !is_named_properties_object && object.has_own_property(vm, property_key)? {
            return Ok(false);
        }

        // 2. Set prototype to prototype.[[GetPrototypeOf]]().
        prototype = object.internal_get_prototype_of(vm)?;
    }

    // 6. Return true.
    Ok(true)
}

/// The hooks of Window's named properties object, https://webidl.spec.whatwg.org/#named-properties-object
static WINDOW_PROPERTIES_HOOKS: JSHostObjectHooks = JSHostObjectHooks {
    get_prototype_of: None,
    set_prototype_of: None,
    is_extensible: None,
    prevent_extensions: Some(window_properties_prevent_extensions),
    get_own_property: Some(window_properties_get_own_property),
    define_own_property: Some(window_properties_define_own_property),
    has_property: None,
    get: None,
    set: None,
    delete_property: Some(window_properties_delete_property),
    own_property_keys: None,
    is_cacheable_for_inherited_property: None,
    error_data: None,
    get_indexed_value: None,
    has_own_index: None,
    first_possible_index_of: None,
    preserve_identity: None,
};

// https://webidl.spec.whatwg.org/#named-properties-object-setprototypeof
// NB: Only a ShadowRealm's global prototype chain is mutable, so [[SetPrototypeOf]] is always SetImmutablePrototype, which
//     the class flag gives the object.
static WINDOW_PROPERTIES_HOST_CLASS: JSHostClass = JSHostClass::new(
    JS_HOST_CLASS_OBJECT,
    "WindowProperties",
    None,
    (&raw const WINDOW_PROPERTIES_HOOKS).cast(),
    JS_HOST_CLASS_MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS
        | JS_HOST_CLASS_IMMUTABLE_PROTOTYPE
        | JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE
        | JS_HOST_CLASS_NOT_ELIGIBLE_FOR_OWN_PROPERTY_ENUMERATION_FAST_PATH,
);

/// Creates Window's named properties object in the realm, https://webidl.spec.whatwg.org/#named-properties-object, with
/// the interface prototype object of the interface Window inherits from as its prototype.
pub(crate) fn create_window_named_properties_object(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) -> Gc<Object> {
    // SAFETY: The class is of kind JS_HOST_CLASS_OBJECT, and the object has neither a wrappable nor host data.
    let named_properties_object =
        unsafe { HostObject::create(vm, realm, &WINDOW_PROPERTIES_HOST_CLASS, Some(prototype), None, None) }
            .upcast::<Object>();
    define_to_string_tag(vm, named_properties_object, "WindowProperties");
    named_properties_object
}

// https://webidl.spec.whatwg.org/#named-properties-object-getownproperty
unsafe extern "C" fn window_properties_get_own_property(
    named_properties_object: *mut JSObject,
    property_key: JSPropertyKey,
    out: *mut JSPropertyDescriptor,
) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live object of its class and a key, and a descriptor to write to.
    let ((named_properties_object, vm), property_key) = unsafe {
        (
            wrapper_and_vm(named_properties_object),
            property_key_lent_to_hook(&property_key),
        )
    };
    let descriptor = window_properties_get_own_property_steps(vm, named_properties_object, property_key);
    if let Ok(descriptor) = &descriptor {
        // SAFETY: The runtime passes a descriptor to write to.
        unsafe { out.write(property_descriptor_for_hook(descriptor.as_ref())) };
    }
    completion_into_abi(descriptor.map(|_| ()))
}

fn window_properties_get_own_property_steps(
    vm: &Vm,
    named_properties_object: Gc<Object>,
    property_key: &PropertyKey,
) -> ThrowCompletionOr<Option<PropertyDescriptor>> {
    let realm = named_properties_object.shape().realm();
    let window_wrapper = realm.global_object();
    let info = legacy_platform_object_info_of(window_wrapper);
    if is_named_property_exposed_on_object(vm, info, window_wrapper, property_key, NameIsSupported::No)? {
        let window = window_from_global_object(window_wrapper)
            .expect("the global object of the realm of Window's named properties object is a Window");
        let window = NonNull::new(window.as_ptr()).expect("a Window is a cell");
        let value = window_named_item_value(realm, window, &property_key_to_utf16_fly_string(property_key));
        verify_value_is_of_world_of_realm(vm, realm, value, "the named property of", &|| "Window".into());
        // NB: Window is [LegacyUnenumerableNamedProperties].
        return Ok(Some(PropertyDescriptor {
            value: Some(value),
            writable: Some(true),
            enumerable: Some(false),
            configurable: Some(true),
            ..Default::default()
        }));
    }

    named_properties_object.ordinary_get_own_property(vm, property_key)
}

// https://webidl.spec.whatwg.org/#named-properties-object-defineownproperty
unsafe extern "C" fn window_properties_define_own_property(
    _: *mut JSObject,
    _: JSPropertyKey,
    _: *mut JSPropertyDescriptor,
    _: *const JSPropertyDescriptor,
) -> JSCompletion {
    completion_into_abi(Ok(false))
}

// https://webidl.spec.whatwg.org/#named-properties-object-delete
unsafe extern "C" fn window_properties_delete_property(_: *mut JSObject, _: JSPropertyKey) -> JSCompletion {
    completion_into_abi(Ok(false))
}

// https://webidl.spec.whatwg.org/#named-properties-object-preventextensions
// NB: Failing keeps the named properties object extensible.
unsafe extern "C" fn window_properties_prevent_extensions(_: *mut JSObject) -> JSCompletion {
    completion_into_abi(Ok(false))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IgnoreNamedProps {
    No,
    Yes,
}

/// A property that a legacy platform object exposes for a supported property index or name. Such a property is always
/// a configurable data property.
struct LegacyPlatformObjectSpecialProperty {
    value: Value,
    writable: bool,
    enumerable: bool,
}

impl LegacyPlatformObjectSpecialProperty {
    fn into_property_descriptor(self) -> PropertyDescriptor {
        PropertyDescriptor {
            value: Some(self.value),
            writable: Some(self.writable),
            enumerable: Some(self.enumerable),
            configurable: Some(true),
            ..Default::default()
        }
    }
}

/// Steps 1 and 2 of https://webidl.spec.whatwg.org/#LegacyPlatformObjectGetOwnProperty, which return the indexed or
/// named property named P if O exposes one. Step 3 is left to the callers.
fn legacy_platform_object_indexed_or_named_property(
    vm: &Vm,
    info: &LegacyPlatformObjectInfo,
    wrapper: Gc<Object>,
    property_key: &PropertyKey,
    mut ignore_named_props: IgnoreNamedProps,
) -> ThrowCompletionOr<Option<LegacyPlatformObjectSpecialProperty>> {
    // 1. If O supports indexed properties and P is an array index, then:
    if info.supports_indexed_properties && property_key.is_number() {
        // 1. Let index be the result of calling ToUint32(P).
        let index = property_key.as_number();

        // 2. If index is a supported property index, then:
        if let Some(value) = item_value(vm, info, wrapper, index) {
            verify_value_is_of_world_of_realm(vm, wrapper.shape().realm(), value, "the indexed property of", &|| {
                interface_name_of_wrapper(wrapper)
            });
            // 1. Let operation be the operation used to declare the indexed property getter.
            // 2. Let value be an uninitialized variable.
            // 3. If operation was defined without an identifier, then set value to the result of performing the steps
            //    listed in the interface description to determine the value of an indexed property with index as the
            //    index.
            // 4. Otherwise, operation was defined with an identifier. Set value to the result of performing the method
            //    steps of operation with O as this and « index » as the argument values.
            // 5. Let desc be a newly created Property Descriptor with no fields.
            // 6. Set desc.[[Value]] to the result of converting value to a JavaScript value.
            // 7. If O implements an interface with an indexed property setter, then set desc.[[Writable]] to true,
            //    otherwise set it to false.
            // 8. Set desc.[[Enumerable]] and desc.[[Configurable]] to true.
            // 9. Return desc.
            return Ok(Some(LegacyPlatformObjectSpecialProperty {
                value,
                writable: info.has_indexed_property_setter,
                enumerable: true,
            }));
        }

        // 3. Set ignoreNamedProps to true.
        ignore_named_props = IgnoreNamedProps::Yes;
    }

    // 2. If O supports named properties and ignoreNamedProps is false, then:
    if info.supports_named_properties && ignore_named_props == IgnoreNamedProps::No {
        // 1. If the result of running the named property visibility algorithm with property name P and object O is
        //    true, then:
        if is_named_property_exposed_on_object(vm, info, wrapper, property_key, NameIsSupported::No)? {
            let property_name = property_key_to_utf16_fly_string(property_key);

            // 1. Let operation be the operation used to declare the named property getter.
            // 2. Let value be an uninitialized variable.
            // 3. If operation was defined without an identifier, then set value to the result of performing the steps
            //    listed in the interface description to determine the value of a named property with P as the name.
            // 4. Otherwise, operation was defined with an identifier. Set value to the result of performing the method
            //    steps of operation with O as this and « P » as the argument values.
            let value = named_item_value(info, wrapper, &property_name);
            verify_value_is_of_world_of_realm(vm, wrapper.shape().realm(), value, "the named property of", &|| {
                interface_name_of_wrapper(wrapper)
            });

            // 5. Let desc be a newly created Property Descriptor with no fields.
            // 6. Set desc.[[Value]] to the result of converting value to a JavaScript value.
            // 7. If O implements an interface with a named property setter, then set desc.[[Writable]] to true,
            //    otherwise set it to false.
            // 8. If O implements an interface with the [LegacyUnenumerableNamedProperties] extended attribute, then set
            //    desc.[[Enumerable]] to false, otherwise set it to true.
            // 9. Set desc.[[Configurable]] to true.
            // 10. Return desc.
            return Ok(Some(LegacyPlatformObjectSpecialProperty {
                value,
                writable: info.has_named_property_setter,
                enumerable: !info.has_legacy_unenumerable_named_properties_interface_extended_attribute,
            }));
        }
    }

    Ok(None)
}

/// https://webidl.spec.whatwg.org/#LegacyPlatformObjectGetOwnProperty
fn platform_object_get_own_property(
    vm: &Vm,
    info: &LegacyPlatformObjectInfo,
    wrapper: Gc<Object>,
    property_key: &PropertyKey,
    ignore_named_props: IgnoreNamedProps,
) -> ThrowCompletionOr<Option<PropertyDescriptor>> {
    if let Some(property) =
        legacy_platform_object_indexed_or_named_property(vm, info, wrapper, property_key, ignore_named_props)?
    {
        return Ok(Some(property.into_property_descriptor()));
    }

    // 3. Return OrdinaryGetOwnProperty(O, P).
    wrapper.ordinary_get_own_property(vm, property_key)
}

/// https://webidl.spec.whatwg.org/#invoke-indexed-setter
fn invoke_indexed_property_setter(
    info: &LegacyPlatformObjectInfo,
    wrapper: Gc<Object>,
    property_key: &PropertyKey,
    value: Value,
) -> ThrowCompletionOr<()> {
    // 1. Let index be the result of calling ? ToUint32(P).
    let index = property_key.as_number();

    // 2. Let creating be true if index is not a supported property index, and false otherwise.
    let creating = !is_supported_property_index(info, wrapper, index);

    // NB: The indexed property setter of a select element, the only interface implemented in C++ with one, is run here.
    if let Some(select) = DomNode::of_wrapper(&wrapper, NodeClassId::HTMLSelectElement) {
        // 3. Let operation be the operation used to declare the indexed property setter.
        // 4. Let T be the type of the second argument of operation.
        // 5. Let value be the result of converting V to an IDL value of type T.
        let value = nullable_option_element_of_value(value)?;

        // 6. If operation was defined without an identifier, then:
        //    1. If creating is true, then perform the steps listed in the interface description to set the value of a
        //       new indexed property with index as the index and value as the value.
        //    2. Otherwise, creating is false. Perform the steps listed in the interface description to set the value
        //       of an existing indexed property with index as the index and value as the value.
        // 7. Otherwise, operation was defined with an identifier. Perform the method steps of operation with O as this
        //    and « index, value » as the argument values.
        // NB: The operation of a select element has no identifier, and its steps are the same whether creating is true
        //     or false.

        // https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-setter
        // When the user agent is to set the value of a new indexed property or set the value of an existing indexed
        // property for a select element, it must instead run the corresponding algorithm on the select element's
        // options collection.
        return with_call_context(Vm::of_this_thread(), wrapper.shape().realm(), |cx| {
            with_custom_element_reactions(|| {
                dom_bindings::set_value_of_indexed_property_of_options(
                    cx,
                    select.cell(),
                    index,
                    value.as_ref().map(DomNode::cell),
                )
            })
            .map_err(|exception| options_exception(exception).throw(cx))
        });
    }

    // FIXME: We do not have this information at this point, so converting the value is left as an exercise to the
    //        generated special operations of the interface.
    // 3. Let operation be the operation used to declare the indexed property setter.
    // 4. Let T be the type of the second argument of operation.
    // 5. Let value be the result of converting V to an IDL value of type T.

    // 6. If operation was defined without an identifier, then:
    let setter = if !info.indexed_property_setter_has_identifier {
        // 1. If creating is true, then perform the steps listed in the interface description to set the value of a new
        //    indexed property with index as the index and value as the value.
        if creating {
            declared_special_operation(info.set_value_of_new_indexed_property)
        }
        // 2. Otherwise, creating is false. Perform the steps listed in the interface description to set the value of
        //    an existing indexed property with index as the index and value as the value.
        else {
            declared_special_operation(info.set_value_of_existing_indexed_property)
        }
    }
    // 7. Otherwise, operation was defined with an identifier. Perform the method steps of operation with O as this and
    //    « index, value » as the argument values.
    else {
        declared_special_operation(info.set_value_of_indexed_property)
    };

    // SAFETY: The wrapper and the value are live.
    unsafe { setter(wrapper_into_abi(wrapper), index, value.to_raw()) }
        .into_completion()
        .map(|_| ())
}

fn nullable_option_element_of_value(value: Value) -> ThrowCompletionOr<Option<DomNode>> {
    if value.is_nullish() {
        return Ok(None);
    }
    let option = value
        .is_object()
        .then(|| value.as_object())
        .and_then(|object| DomNode::of_wrapper(&object, NodeClassId::HTMLOptionElement));
    match option {
        Some(option) => Ok(Some(option)),
        None => Vm::of_this_thread().throw_completion(
            ErrorKind::TypeError,
            ErrorType::NotAnObjectOfType,
            &[&"HTMLOptionElement"],
        ),
    }
}

/// https://webidl.spec.whatwg.org/#invoke-named-setter
fn invoke_named_property_setter(
    info: &LegacyPlatformObjectInfo,
    wrapper: Gc<Object>,
    property_name: &Utf16FlyString,
    value: Value,
) -> ThrowCompletionOr<()> {
    // 1. Let creating be true if P is not a supported property name, and false otherwise.
    let creating = !is_supported_property_name(info, wrapper, property_name);

    // FIXME: We do not have this information at this point, so converting the value is left as an exercise to the
    //        generated special operations of the interface.
    // 2. Let operation be the operation used to declare the indexed property setter.
    // 3. Let T be the type of the second argument of operation.
    // 4. Let value be the result of converting V to an IDL value of type T.

    // 5. If operation was defined without an identifier, then:
    let setter = if !info.named_property_setter_has_identifier {
        // 1. If creating is true, then perform the steps listed in the interface description to set the value of a new
        //    named property with P as the name and value as the value.
        if creating {
            declared_special_operation(info.set_value_of_new_named_property)
        }
        // 2. Otherwise, creating is false. Perform the steps listed in the interface description to set the value of
        //    an existing named property with P as the name and value as the value.
        else {
            declared_special_operation(info.set_value_of_existing_named_property)
        }
    }
    // 6. Otherwise, operation was defined with an identifier. Perform the method steps of operation with O as this and
    //    « P, value » as the argument values.
    else {
        declared_special_operation(info.set_value_of_named_property)
    };

    // SAFETY: The wrapper, the name and the value are live.
    unsafe { setter(wrapper_into_abi(wrapper), property_name.raw_identity(), value.to_raw()) }
        .into_completion()
        .map(|_| ())
}

/// OrdinaryDefineOwnProperty, after which a wrapper that gained an own property keeps its identity: the expando stays
/// alive as long as the wrappable does.
pub(crate) fn ordinary_define_own_property_and_preserve_wrapper_if_needed(
    vm: &Vm,
    wrapper: Gc<Object>,
    property_key: &PropertyKey,
    property_descriptor: &mut PropertyDescriptor,
    precomputed_get_own_property: Option<Option<PropertyDescriptor>>,
) -> ThrowCompletionOr<bool> {
    let own_property = match precomputed_get_own_property {
        Some(own_property) => own_property,
        None => wrapper.ordinary_get_own_property(vm, property_key)?,
    };
    let already_had_own_property = own_property.is_some();
    let result = wrapper.ordinary_define_own_property(vm, property_key, property_descriptor, Some(&own_property))?;
    if result && !already_had_own_property {
        preserve_wrapper_after_adding_an_own_property(vm, wrapper);
    }
    Ok(result)
}

/// The arguments that the runtime passes a [[DefineOwnProperty]] hook.
///
/// # Safety
///
/// The arguments must be those that the runtime passed to the hook that is running.
#[inline(always)]
unsafe fn define_own_property_arguments(
    wrapper: *mut JSObject,
    property_key: &JSPropertyKey,
    descriptor: *mut JSPropertyDescriptor,
    precomputed_get_own_property: *const JSPropertyDescriptor,
) -> (
    Gc<Object>,
    &Vm,
    &PropertyKey,
    PropertyDescriptor,
    Option<Option<PropertyDescriptor>>,
) {
    // SAFETY: The runtime lends the hook a live wrapper of its class, a key, a present descriptor that it may write
    //         back, and null or the result of a [[GetOwnProperty]] it already ran.
    unsafe {
        let (wrapper, vm) = wrapper_and_vm(wrapper);
        (
            wrapper,
            vm,
            property_key_lent_to_hook(property_key),
            property_descriptor_lent_to_hook(&*descriptor).expect("the runtime passes a present descriptor"),
            precomputed_get_own_property
                .as_ref()
                .map(|precomputed| property_descriptor_lent_to_hook(precomputed)),
        )
    }
}

/// Preserves the wrapper, as script made its identity outlive the references to it, so that the wrapper is not dropped
/// and recreated anymore.
pub(crate) fn preserve_identity_of_wrapper(wrapper: Gc<Object>) {
    // SAFETY: The wrapper is live.
    unsafe { web_bindings_preserve_identity_of_platform_object(wrapper_into_abi(wrapper).cast()) };
}

unsafe extern "C" fn set_prototype_of(wrapper: *mut JSObject, prototype: *mut JSObject) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live wrapper of its class, and null or a live prototype.
    let (wrapper, vm) = unsafe { wrapper_and_vm(wrapper) };
    let prototype = (!prototype.is_null()).then(|| {
        // SAFETY: As above.
        unsafe { object_from_abi(prototype) }
    });

    let old_prototype = wrapper.prototype();
    let result = wrapper.ordinary_set_prototype_of(vm, prototype);
    if matches!(result, Ok(true)) && old_prototype != wrapper.prototype() {
        preserve_wrapper(vm, wrapper);
    }
    completion_into_abi(result)
}

unsafe extern "C" fn prevent_extensions(wrapper: *mut JSObject) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live wrapper of its class.
    let (wrapper, vm) = unsafe { wrapper_and_vm(wrapper) };

    let was_extensible = wrapper.extensible();
    let result = wrapper.ordinary_prevent_extensions(vm);
    if matches!(result, Ok(true)) && was_extensible && !wrapper.extensible() {
        preserve_wrapper(vm, wrapper);
    }
    completion_into_abi(result)
}

unsafe extern "C" fn define_own_property(
    wrapper: *mut JSObject,
    property_key: JSPropertyKey,
    descriptor: *mut JSPropertyDescriptor,
    precomputed_get_own_property: *const JSPropertyDescriptor,
) -> JSCompletion {
    // SAFETY: The runtime passes the hook its arguments.
    let (wrapper, vm, property_key, mut property_descriptor, precomputed_get_own_property) =
        unsafe { define_own_property_arguments(wrapper, &property_key, descriptor, precomputed_get_own_property) };
    let result = ordinary_define_own_property_and_preserve_wrapper_if_needed(
        vm,
        wrapper,
        property_key,
        &mut property_descriptor,
        precomputed_get_own_property,
    );
    // SAFETY: The runtime passes a descriptor that the hook may write back.
    unsafe { descriptor.write(property_descriptor_for_hook(Some(&property_descriptor))) };
    completion_into_abi(result)
}

// https://webidl.spec.whatwg.org/#legacy-platform-object-getownproperty
unsafe extern "C" fn legacy_platform_object_get_own_property(
    wrapper: *mut JSObject,
    property_key: JSPropertyKey,
    out: *mut JSPropertyDescriptor,
) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live wrapper of its class and a key, and a descriptor to write to.
    let ((wrapper, vm), property_key) = unsafe { (wrapper_and_vm(wrapper), property_key_lent_to_hook(&property_key)) };
    let info = legacy_platform_object_info_of(wrapper);

    // 1. Return ? LegacyPlatformObjectGetOwnProperty(O, P, false).
    let descriptor = platform_object_get_own_property(vm, info, wrapper, property_key, IgnoreNamedProps::No);
    if let Ok(descriptor) = &descriptor {
        // SAFETY: The runtime passes a descriptor to write to.
        unsafe { out.write(property_descriptor_for_hook(descriptor.as_ref())) };
    }
    completion_into_abi(descriptor.map(|_| ()))
}

// https://webidl.spec.whatwg.org/#legacy-platform-object-set
unsafe extern "C" fn legacy_platform_object_set(
    wrapper: *mut JSObject,
    property_key: JSPropertyKey,
    value: JSValue,
    receiver: JSValue,
    cache_metadata: *mut JSSetCacheMetadata,
    phase: u8,
) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live wrapper of its class, a key, a value and a receiver, and its cache
    //         metadata.
    let ((wrapper, vm), property_key, value, receiver, cache_metadata) = unsafe {
        (
            wrapper_and_vm(wrapper),
            property_key_lent_to_hook(&property_key),
            Value::from_raw(value),
            Value::from_raw(receiver),
            set_cache_metadata_lent_to_hook(cache_metadata),
        )
    };

    // OPTIMIZATION: An interface that supports no named properties has indexed properties only, which a key that is
    //               no array index cannot name. For such a key each of the object's internal methods is the ordinary
    //               one, so this is OrdinarySet, and the runtime can keep what it finds for the next set at the same
    //               place.
    if !legacy_platform_object_info_of(wrapper).supports_named_properties && !property_key.is_number() {
        let phase = lookup_phase_lent_to_hook(phase);
        return completion_into_abi(wrapper.ordinary_set(vm, property_key, value, receiver, cache_metadata, phase));
    }

    completion_into_abi(legacy_platform_object_set_steps(
        vm,
        wrapper,
        property_key,
        value,
        receiver,
    ))
}

fn legacy_platform_object_set_steps(
    vm: &Vm,
    wrapper: Gc<Object>,
    property_key: &PropertyKey,
    value: Value,
    receiver: Value,
) -> ThrowCompletionOr<bool> {
    let info = legacy_platform_object_info_of(wrapper);

    // 1. If O and Receiver are the same object, then:
    if receiver.is_object() && receiver.as_object() == wrapper {
        // 1. If O implements an interface with an indexed property setter and P is an array index, then:
        if info.has_indexed_property_setter && property_key.is_number() {
            // 1. Invoke the indexed property setter on O with P and V.
            invoke_indexed_property_setter(info, wrapper, property_key, value)?;

            // 2. Return true.
            return Ok(true);
        }

        // 2. If O implements an interface with a named property setter and P is a String, then:
        // NB: A PropertyKey containing a number is a String (it can only be a String or a Symbol, the number
        //     representation is an optimization).
        if info.has_named_property_setter && (property_key.is_string() || property_key.is_number()) {
            // 1. Invoke the named property setter on O with P and V.
            invoke_named_property_setter(info, wrapper, &property_key_to_utf16_fly_string(property_key), value)?;

            // 2. Return true.
            return Ok(true);
        }
    }

    // 2. Let ownDesc be ? LegacyPlatformObjectGetOwnProperty(O, P, true).
    let own_descriptor = platform_object_get_own_property(vm, info, wrapper, property_key, IgnoreNamedProps::Yes)?;

    // 3. Perform ? OrdinarySetWithOwnDescriptor(O, P, V, Receiver, ownDesc).
    // NOTE: The spec says "perform" instead of "return", meaning nothing will be returned on this path according to
    //       the spec, which isn't possible to do. Let's treat it as though it says "return" instead of "perform".
    wrapper.ordinary_set_with_own_descriptor(
        vm,
        property_key,
        value,
        receiver,
        own_descriptor,
        None,
        PropertyLookupPhase::OwnProperty,
    )
}

// https://webidl.spec.whatwg.org/#legacy-platform-object-defineownproperty
unsafe extern "C" fn legacy_platform_object_define_own_property(
    wrapper: *mut JSObject,
    property_key: JSPropertyKey,
    descriptor: *mut JSPropertyDescriptor,
    precomputed_get_own_property: *const JSPropertyDescriptor,
) -> JSCompletion {
    // SAFETY: The runtime passes the hook its arguments.
    let (wrapper, vm, property_key, mut property_descriptor, precomputed_get_own_property) =
        unsafe { define_own_property_arguments(wrapper, &property_key, descriptor, precomputed_get_own_property) };
    let result = legacy_platform_object_define_own_property_steps(
        vm,
        wrapper,
        property_key,
        &mut property_descriptor,
        precomputed_get_own_property,
    );
    // SAFETY: The runtime passes a descriptor that the hook may write back.
    unsafe { descriptor.write(property_descriptor_for_hook(Some(&property_descriptor))) };
    completion_into_abi(result)
}

fn legacy_platform_object_define_own_property_steps(
    vm: &Vm,
    wrapper: Gc<Object>,
    property_key: &PropertyKey,
    property_descriptor: &mut PropertyDescriptor,
    mut precomputed_get_own_property: Option<Option<PropertyDescriptor>>,
) -> ThrowCompletionOr<bool> {
    let info = legacy_platform_object_info_of(wrapper);

    // 1. If O supports indexed properties and P is an array index, then:
    if info.supports_indexed_properties && property_key.is_number() {
        // 1. If the result of calling IsDataDescriptor(Desc) is false, then return false.
        if !property_descriptor.is_data_descriptor() {
            return Ok(false);
        }

        // 2. If O does not implement an interface with an indexed property setter, then return false.
        if !info.has_indexed_property_setter {
            return Ok(false);
        }

        // 3. Invoke the indexed property setter on O with P and Desc.[[Value]].
        let value = property_descriptor.value.unwrap_or(Value::UNDEFINED);
        invoke_indexed_property_setter(info, wrapper, property_key, value)?;

        // 4. Return true.
        return Ok(true);
    }

    // 2. If O supports named properties, O does not implement an interface with the [Global] extended attribute, P is
    //    a String, and P is not an unforgeable property name of O, then:
    // NB: A PropertyKey containing a number is a String (it can only be a String or a Symbol, the number
    //     representation is an optimization).
    // FIXME: Check if P is not an unforgeable property name of O
    if info.supports_named_properties
        && !info.has_global_interface_extended_attribute
        && (property_key.is_string() || property_key.is_number())
    {
        let property_name = property_key_to_utf16_fly_string(property_key);

        // 1. Let creating be true if P is not a supported property name, and false otherwise.
        let creating = !is_supported_property_name(info, wrapper, &property_name);

        // 2. If O implements an interface with the [LegacyOverrideBuiltIns] extended attribute or O does not have an
        //    own property named P, then:
        // NOTE: Own property lookup has to be done manually instead of using Object::has_own_property, as that would
        //       use the overridden internal_get_own_property.
        let has_legacy_override_built_ins = info.has_legacy_override_built_ins_interface_extended_attribute;
        if !has_legacy_override_built_ins && precomputed_get_own_property.is_none() {
            // AD-HOC: Avoid computing the [[GetOwnProperty]] multiple times.
            precomputed_get_own_property = Some(wrapper.ordinary_get_own_property(vm, property_key)?);
        }
        if has_legacy_override_built_ins || matches!(precomputed_get_own_property, Some(None)) {
            // 1. If creating is false and O does not implement an interface with a named property setter, then return
            //    false.
            if !creating && !info.has_named_property_setter {
                return Ok(false);
            }

            // 2. If O implements an interface with a named property setter, then:
            if info.has_named_property_setter {
                // 1. If the result of calling IsDataDescriptor(Desc) is false, then return false.
                if !property_descriptor.is_data_descriptor() {
                    return Ok(false);
                }

                // 2. Invoke the named property setter on O with P and Desc.[[Value]].
                let value = property_descriptor.value.unwrap_or(Value::UNDEFINED);
                invoke_named_property_setter(info, wrapper, &property_name, value)?;

                // 3. Return true.
                return Ok(true);
            }
        }
    }

    // 3. Return ! OrdinaryDefineOwnProperty(O, P, Desc).
    ordinary_define_own_property_and_preserve_wrapper_if_needed(
        vm,
        wrapper,
        property_key,
        property_descriptor,
        precomputed_get_own_property,
    )
}

// https://webidl.spec.whatwg.org/#legacy-platform-object-delete
unsafe extern "C" fn legacy_platform_object_delete(
    wrapper: *mut JSObject,
    property_key: JSPropertyKey,
) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live wrapper of its class and a key.
    let ((wrapper, vm), property_key) = unsafe { (wrapper_and_vm(wrapper), property_key_lent_to_hook(&property_key)) };
    completion_into_abi(legacy_platform_object_delete_steps(vm, wrapper, property_key))
}

fn legacy_platform_object_delete_steps(
    vm: &Vm,
    wrapper: Gc<Object>,
    property_key: &PropertyKey,
) -> ThrowCompletionOr<bool> {
    let info = legacy_platform_object_info_of(wrapper);

    // 1. If O supports indexed properties and P is an array index, then:
    if info.supports_indexed_properties && property_key.is_number() {
        // 1. Let index be the result of calling ! ToUint32(P).
        let index = property_key.as_number();

        // 2. If index is not a supported property index, then return true.
        // 3. Return false.
        return Ok(!is_supported_property_index(info, wrapper, index));
    }

    // 2. If O supports named properties, O does not implement an interface with the [Global] extended attribute and
    //    the result of calling the named property visibility algorithm with property name P and object O is true,
    //    then:
    if info.supports_named_properties
        && !info.has_global_interface_extended_attribute
        && is_named_property_exposed_on_object(vm, info, wrapper, property_key, NameIsSupported::No)?
    {
        // 1. If O does not implement an interface with a named property deleter, then return false.
        if !info.has_named_property_deleter {
            return Ok(false);
        }

        // FIXME: It's unfortunate that this is done twice, once in is_named_property_exposed_on_object and here.
        let property_name = property_key_to_utf16_fly_string(property_key);

        // 2. Let operation be the operation used to declare the named property deleter.
        // 3. If operation was defined without an identifier, then:
        //    1. Perform the steps listed in the interface description to delete an existing named property with P as
        //       the name.
        //    2. If the steps indicated that the deletion failed, then return false.
        // 4. Otherwise, operation was defined with an identifier:
        //    1. Perform method steps of operation with O as this and « P » as the argument values.
        //    2. If operation was declared with a return type of boolean and the steps returned false, then return
        //       false.
        let delete_value = declared_special_operation(info.delete_value);
        // SAFETY: The wrapper and the name are live.
        let deletion_result =
            unsafe { delete_value(wrapper_into_abi(wrapper), property_name.raw_identity()) }.into_completion()?;
        if deletion_result.to_raw() == Value::FALSE.to_raw() {
            return Ok(false);
        }

        // 5. Return true.
        return Ok(true);
    }

    // 3. If O has an own property with name P, then:
    // NOTE: This has to be done manually instead of using Object::has_own_property, as that would use the overridden
    //       internal_get_own_property.
    if let Some(own_property) = wrapper.ordinary_get_own_property(vm, property_key)? {
        // 1. If the property is not configurable, then return false.
        if !own_property
            .configurable
            .expect("OrdinaryGetOwnProperty returns a complete descriptor")
        {
            return Ok(false);
        }

        // 2. Otherwise, remove the property from O.
        wrapper.storage_delete(vm, property_key);
    }

    // 4. Return true.
    Ok(true)
}

// https://webidl.spec.whatwg.org/#legacy-platform-object-preventextensions
unsafe extern "C" fn legacy_platform_object_prevent_extensions(_: *mut JSObject) -> JSCompletion {
    // 1. Return false.
    // Spec Note: Note: this keeps legacy platform objects extensible by making [[PreventExtensions]] fail for them.
    completion_into_abi(Ok(false))
}

// https://webidl.spec.whatwg.org/#legacy-platform-object-ownpropertykeys
unsafe extern "C" fn legacy_platform_object_own_property_keys(
    wrapper: *mut JSObject,
    keys: *mut JSValueSink,
) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live wrapper of its class.
    let (wrapper, vm) = unsafe { wrapper_and_vm(wrapper) };
    let info = legacy_platform_object_info_of(wrapper);

    // 1. Let keys be a new empty list of JavaScript String and Symbol values.
    // NB: keys is the engine's list, which it passes in empty.
    // SAFETY: The runtime passes the sink of the call.
    let append_to_keys = |key: Value| unsafe { append_to_sink_of_hook(keys, key) };

    // 2. If O supports indexed properties, then for each index of O’s supported property indices, in ascending
    //    numerical order, append ! ToString(index) to keys.
    if info.supports_indexed_properties {
        for index in 0..=u32::MAX {
            if !is_supported_property_index(info, wrapper, index) {
                break;
            }
            append_to_keys(Value::from_string(PrimitiveString::create_from_unsigned_integer(
                vm,
                u64::from(index),
            )));
        }
    }

    // 3. If O supports named properties, then for each P of O’s supported property names that is visible according to
    //    the named property visibility algorithm, append P to keys.
    if info.supports_named_properties {
        let mut thrown = None;
        for_each_supported_property_name(info, wrapper, |named_property| {
            let property_key = PropertyKey::from(named_property.clone());
            match is_named_property_exposed_on_object(vm, info, wrapper, &property_key, NameIsSupported::Yes) {
                Ok(true) => append_to_keys(Value::from_string(PrimitiveString::create_from_fly_string(
                    vm,
                    named_property,
                ))),
                Ok(false) => {}
                Err(throw) => {
                    thrown = Some(throw);
                    return false;
                }
            }
            true
        });
        if let Some(throw) = thrown {
            return completion_into_abi::<()>(Err(throw));
        }
    }

    // 4. For each P of O’s own property keys that is a String, in ascending chronological order of property creation,
    //    append P to keys.
    // 5. For each P of O’s own property keys that is a Symbol, in ascending chronological order of property creation,
    //    append P to keys.
    // NB: OrdinaryOwnPropertyKeys lists every String key before any Symbol key, but puts array indices first, in
    //     ascending numeric order, rather than in order of creation.
    let own_keys = match wrapper.ordinary_own_property_keys(vm) {
        Ok(own_keys) => own_keys,
        Err(throw) => return completion_into_abi::<()>(Err(throw)),
    };
    for index in 0..own_keys.len() {
        append_to_keys(own_keys.get(index).expect("the index is in bounds"));
    }

    // FIXME: 6. Assert: keys has no duplicate items.

    // 7. Return keys.
    completion_into_abi(Ok(()))
}

unsafe extern "C" fn legacy_platform_object_is_cacheable_for_inherited_property(wrapper: *mut JSObject) -> bool {
    // SAFETY: The runtime lends the hook a live wrapper of its class.
    let (wrapper_object, vm) = unsafe { wrapper_and_vm(wrapper) };
    let info = legacy_platform_object_info_of(wrapper_object);
    if !info.supports_named_properties || !info.has_legacy_override_built_ins_interface_extended_attribute {
        return true;
    }
    // NB: Only a wrapper of a Document in the main world has to look up its named properties anew each time.
    let is_document = wrappable_of(&wrapper_object).is_some_and(|wrappable| {
        // SAFETY: The wrapper keeps the object that it wraps alive.
        unsafe { dom_bindings::node_class_id_of_wrappable(wrappable) }.is_a(NodeClassId::Document)
    });
    is_document && wrapper_world_of(vm, wrapper_object.shape().realm()).is_main_world()
}

// Every in-range index of a static NodeList is an own property that returns a wrapper for the node
// there. A different node cannot give the same wrapper. Leave a possible match to the regular getter
// and equality check, as one node can have wrappers in different worlds.
unsafe extern "C" fn first_possible_index_of(
    wrapper: *mut JSObject,
    search: *mut JSObject,
    start: u32,
    end: u32,
) -> u32 {
    use crate::bindings::interface::{implementation_of, is_exact_wrapper};
    use crate::dom::node_list::NodeList;

    // SAFETY: The runtime lends the hook two live objects, the first a wrapper of this class.
    let (wrapper, vm) = unsafe { wrapper_and_vm(wrapper) };
    if !is_exact_wrapper::<NodeList>(wrapper) {
        return start;
    }
    // SAFETY: The search object is live for the duration of this hook.
    let search = unsafe { object_from_abi(search) };
    let Some(node) = DomNode::of_wrapper(&search, NodeClassId::Node) else {
        return start;
    };
    let list = implementation_of::<NodeList>(wrapper);
    libweb_rust::dom::collection::first_possible_index_of(
        crate::bindings::world::on_main_thread(vm),
        list.collection(),
        node.cell(),
        start,
        end,
    )
}

// OPTIMIZATION: LegacyPlatformObjectGetOwnProperty ignores named properties for unsupported indices.
//               Only ordinary indexed properties remain to be checked in that case.
unsafe extern "C" fn indexed_legacy_platform_object_has_own_index(wrapper: *mut JSObject, index: u32) -> bool {
    // SAFETY: The runtime lends the hook a live wrapper of its class.
    let wrapper = unsafe { object_from_abi(wrapper) };
    is_supported_property_index(legacy_platform_object_info_of(wrapper), wrapper, index) || wrapper.indexed_has(index)
}

// OPTIMIZATION: [[Get]] of a supported property index returns the value of the indexed property getter, as the
//               descriptor of LegacyPlatformObjectGetOwnProperty has it, so it is read without one.
unsafe extern "C" fn indexed_legacy_platform_object_get_indexed_value(
    wrapper: *mut JSObject,
    index: u32,
) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live wrapper of its class.
    let (wrapper, vm) = unsafe { wrapper_and_vm(wrapper) };
    let info = legacy_platform_object_info_of(wrapper);
    let value = item_value(vm, info, wrapper, index).unwrap_or(Value::EMPTY);
    verify_value_is_of_world_of_realm(vm, wrapper.shape().realm(), value, "the indexed property of", &|| {
        interface_name_of_wrapper(wrapper)
    });
    completion_into_abi(Ok(value))
}
