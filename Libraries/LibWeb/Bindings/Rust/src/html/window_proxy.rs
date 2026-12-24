/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The internal methods of the WindowProxy exotic object,
//! https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-windowproxy-exotic-object, as the hooks of its host
//! class. LibWeb's C++ code keeps the WindowProxy and its [[Window]], in the host data of the object. The object is
//! created here, in the realm that first hands the WindowProxy to script, and follows its [[Window]] here: into the
//! realm that the [[Window]] has in the wrapper world of the WindowProxy.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{
    Gc, HostObject, JS_HOST_CLASS_IS_PLATFORM_OBJECT, JS_HOST_CLASS_MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS,
    JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS, JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE,
    JS_HOST_CLASS_NOT_ELIGIBLE_FOR_OWN_PROPERTY_ENUMERATION_FAST_PATH, JS_HOST_CLASS_OBJECT,
    JS_HOST_CLASS_REQUIRES_SLOW_ADD_OWN_PROPERTY, JSCompletion, JSGetCacheMetadata, JSHostClass, JSHostObjectHooks,
    JSObject, JSPropertyDescriptor, JSPropertyKey, JSSetCacheMetadata, JSValue, JSValueSink, MarkedVec, Must, Object,
    PrimitiveString, PropertyDescriptor, PropertyKey, PropertyLookupPhase, Realm, ThrowCompletionOr, Value, Vm,
    append_to_sink_of_hook, completion_into_abi, get_cache_metadata_lent_to_hook, host_data_of,
    lookup_phase_lent_to_hook, object_from_abi, property_descriptor_for_hook, property_descriptor_lent_to_hook,
    property_key_lent_to_hook,
};
use liburl_rust::FfiOrigin;
use liburl_rust::origin::Origin;

use crate::bindings::conversions::{
    window_proxy_cell, window_proxy_from_object, window_proxy_object, window_proxy_of_realm,
};
use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::environment_settings_object::on_origin;
use crate::bindings::realm_data::wrapper_world_if_set_up;
use crate::bindings::world_boundary::verify_value_is_of_world_of_realm;
use crate::bindings::world_realms::realm_of_world_for_window;
use crate::bindings::wrapper::{main_world_wrapper, preserve_wrapper, wrap_wrappable_in_realm};
use crate::html::cross_origin::{
    CrossOriginObject, cross_origin_get, cross_origin_get_own_property_helper, cross_origin_own_property_keys,
    cross_origin_property_fallback, cross_origin_security_error, cross_origin_set,
};
use crate::html::navigable::{CppNavigable, append_navigable, document_tree_child_navigable_target_name_property_set};

unsafe extern "C" {
    /// The exotic object of the WindowProxy, or null if no realm handed it to script yet.
    fn web_html_window_proxy_object(window_proxy: *mut c_void) -> *mut c_void;

    /// Makes the exotic object, which has none yet, that of the WindowProxy.
    fn web_html_window_proxy_set_object(window_proxy: *mut c_void, object: *mut c_void);

    /// W, as its Bindings::Wrappable, if it is a Window of this process, and null otherwise, where W is the value of
    /// the [[Window]] internal slot of the WindowProxy.
    pub(crate) fn web_html_window_proxy_window(window_proxy: *mut c_void) -> *mut c_void;

    /// W, as its Bindings::Wrappable, if IsPlatformObjectSameOrigin(W) is true, and null otherwise, where W is the
    /// value of the [[Window]] internal slot of the WindowProxy.
    fn web_html_window_proxy_same_origin_window(window_proxy: *mut c_void) -> *mut c_void;

    /// IsPlatformObjectSameOrigin(W).
    fn web_html_window_proxy_is_same_origin(window_proxy: *mut c_void) -> bool;

    /// The size of the document-tree child navigables of W's associated Document.
    fn web_html_window_proxy_document_tree_child_navigable_count(window_proxy: *mut c_void) -> u32;

    /// The active WindowProxy, or null, of the document-tree child navigable of W's associated Document at the index
    /// in their order, if there is one at the index.
    fn web_html_window_proxy_document_tree_child_navigable(
        window_proxy: *mut c_void,
        index: u32,
        active_window_proxy: &mut *mut c_void,
    ) -> bool;

    /// Calls the callback with each document-tree child navigable of W's associated Document, in their order.
    fn web_html_window_proxy_document_tree_child_navigables(
        window_proxy: *mut c_void,
        navigables: *mut c_void,
        on_navigable: unsafe extern "C" fn(*mut c_void, *mut c_void),
    );

    /// Calls the callback with W's origin.
    fn web_html_window_proxy_window_origin(
        window_proxy: *mut c_void,
        origin: *mut c_void,
        on_origin: unsafe extern "C" fn(*mut c_void, *const FfiOrigin),
    );
}

/// The host class of WindowProxy objects.
pub(crate) static WINDOW_PROXY_CLASS: JSHostClass = JSHostClass::new(
    JS_HOST_CLASS_OBJECT,
    "WindowProxy",
    None,
    (&raw const WINDOW_PROXY_HOOKS).cast(),
    JS_HOST_CLASS_IS_PLATFORM_OBJECT
        | JS_HOST_CLASS_REQUIRES_SLOW_ADD_OWN_PROPERTY
        | JS_HOST_CLASS_NOT_ELIGIBLE_FOR_OWN_PROPERTY_ENUMERATION_FAST_PATH
        | JS_HOST_CLASS_MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS
        | JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE
        | JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS,
);

/// A new exotic object of the WindowProxy, an HTML::WindowProxy, in the realm.
///
/// NB: Direct getters read the wrappable slot of any platform object without checking what it holds, so it stays
///     empty here. [[Window]] is not an implementation object that this proxy wraps.
fn create_window_proxy_object(vm: &Vm, realm: Gc<Realm>, window_proxy: NonNull<c_void>) -> Gc<Object> {
    // SAFETY: The class is of the object kind, and the WindowProxy is a live cell, which the object keeps alive.
    let object = unsafe { HostObject::create(vm, realm, &WINDOW_PROXY_CLASS, None, None, Some(window_proxy)) };
    object.upcast::<Object>()
}

/// The exotic object of the WindowProxy, an HTML::WindowProxy, if a realm handed the WindowProxy to script.
///
/// # Safety
///
/// `window_proxy` must be a live HTML::WindowProxy.
pub(crate) unsafe fn window_proxy_object_if_created(window_proxy: NonNull<c_void>) -> Option<Gc<Object>> {
    // SAFETY: Guaranteed by the caller.
    let object = NonNull::new(unsafe { web_html_window_proxy_object(window_proxy.as_ptr()) })?;
    // SAFETY: The WindowProxy keeps its object alive.
    Some(unsafe { Gc::from_non_null(object.cast()) })
}

/// The exotic object of the WindowProxy, an HTML::WindowProxy, which this creates in the realm if no realm handed the
/// WindowProxy to script before.
///
/// # Safety
///
/// `window_proxy` must be a live HTML::WindowProxy, and `realm` a realm of LibWeb.
pub(crate) unsafe fn ensure_window_proxy_object(
    vm: &Vm,
    window_proxy: NonNull<c_void>,
    realm: Gc<Realm>,
) -> Gc<Object> {
    // SAFETY: Guaranteed by the caller.
    if let Some(object) = unsafe { window_proxy_object_if_created(window_proxy) } {
        return object;
    }
    let object = create_window_proxy_object(vm, realm, window_proxy);
    // SAFETY: Guaranteed by the caller, and the object is new.
    unsafe { web_html_window_proxy_set_object(window_proxy.as_ptr(), object.as_ptr().cast()) };
    // SAFETY: Guaranteed by the caller.
    let window = NonNull::new(unsafe { web_html_window_proxy_window(window_proxy.as_ptr()) });
    if window.is_some() {
        // SAFETY: C++ returns a live Window.
        unsafe { follow_window(vm, object, window) };
    }
    object
}

/// Whether the WindowProxy object in the realm is of the main world. Only a proxy of the main world that stands for a
/// Window of another process is in the empty realm: that of another world is in a realm of its world.
fn is_of_main_world(vm: &Vm, realm: Gc<Realm>) -> bool {
    realm == vm.empty_realm() || wrapper_world_if_set_up(vm, realm).is_some_and(|world| world.is_main_world())
}

/// Retargets the WindowProxy object at its [[Window]], a Window of this process, or at none for one of another process.
///
/// # Safety
///
/// `window` must be absent or the start of the cell of a live Window.
unsafe fn follow_window(vm: &Vm, object: Gc<Object>, window: Option<NonNull<c_void>>) {
    let realm = object.shape().realm();
    if !is_of_main_world(vm, realm) {
        object.set_prototype(vm, None);
        // NB: The proxy of a world other than the main one goes to the realm that its [[Window]], a Window of this
        //     process, has in the world, which this creates if there is none, so that it does not pin the realm of a
        //     Window it followed before, and so that the realm of a call on it is that of its [[Window]], as for the
        //     main world. One that a realm that is being set up creates stays there, as the realm is that of the Window
        //     it is created for, see follow_window_of_global_this_value(). One whose [[Window]] is of another process
        //     stays where it is.
        let (Some(world), Some(window)) = (wrapper_world_if_set_up(vm, realm), window) else {
            return;
        };
        // SAFETY: Guaranteed by the caller.
        let window_realm = unsafe { realm_of_world_for_window(vm, world, window) };
        if object.shape().realm() != window_realm {
            object.set_realm_and_prototype(vm, window_realm, None);
        }
        return;
    }

    let Some(window) = window else {
        // A Window of another process has no realm here, so the proxy belongs to none instead of pinning the realm of
        // the Window it followed.
        object.set_realm_and_prototype(vm, vm.empty_realm(), None);
        return;
    };

    // OPTIMIZATION: Model the current Window wrapper as an engine-internal prototype of the stable WindowProxy.
    //               WindowProxy's [[GetPrototypeOf]] still exposes Window's public prototype, while ordinary property
    //               caches can guard and load through this hidden link. Retargeting the proxy after navigation changes
    //               its shape and invalidates those caches naturally.

    // The proxy's shape keeps its realm alive, so it follows the Window instead of pinning the realm it was created in.
    // SAFETY: Guaranteed by the caller.
    let window_wrapper = unsafe { main_world_wrapper(window) }.expect("a Window has a wrapper in its principal realm");
    object.set_realm_and_prototype(vm, window_wrapper.shape().realm(), Some(window_wrapper));
}

/// Retargets the WindowProxy object that is the global this value of a new realm of a world other than the main one, if
/// it is one, at its [[Window]], once the realm is set up. A proxy that the realm created while it was being set up is
/// in the realm, whose Window may not be the [[Window]] of the proxy when the realm is for a Window that is no longer the
/// active one of its browsing context.
pub(crate) fn follow_window_of_global_this_value(vm: &Vm, realm: Gc<Realm>) {
    let global_this_value = realm.global_environment().global_this_value();
    let Some(window_proxy) = window_proxy_from_object(global_this_value) else {
        return;
    };
    // SAFETY: The object keeps its WindowProxy alive.
    let window = NonNull::new(unsafe { web_html_window_proxy_window(window_proxy_cell(window_proxy)) });
    // SAFETY: C++ returns null or a live Window.
    unsafe { follow_window(vm, global_this_value, window) };
}

/// Creates the exotic object of a WindowProxy, an HTML::WindowProxy, whose [[Window]] is of another process, in no
/// realm.
///
/// # Safety
///
/// `window_proxy` must be a live HTML::WindowProxy without an object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_create_window_proxy_object_in_no_realm(window_proxy: NonNull<c_void>) -> *mut c_void {
    let vm = Vm::of_this_thread();
    create_window_proxy_object(vm, vm.empty_realm(), window_proxy)
        .as_ptr()
        .cast()
}

/// Retargets the exotic object of a WindowProxy at its new [[Window]], given as its Bindings::Wrappable, or null for a
/// Window of another process.
///
/// # Safety
///
/// `object` must be a live WindowProxy object, and `window` null or the start of the cell of a live Window.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_window_proxy_object_did_change_window(object: NonNull<c_void>, window: *mut c_void) {
    let vm = Vm::of_this_thread();
    // SAFETY: Guaranteed by the caller.
    unsafe { follow_window(vm, Gc::from_non_null(object.cast()), NonNull::new(window)) };
}

/// The WindowProxy, an HTML::WindowProxy, whose exotic object is the [[GlobalThisValue]] of the [[GlobalEnv]] of the
/// relevant realm of the Window, given as its Bindings::Wrappable.
///
/// # Safety
///
/// `window` must be the start of the cell of a live Window of a browsing context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_global_this_window_proxy_of_window(window: NonNull<c_void>) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let window_wrapper = unsafe { main_world_wrapper(window) }.expect("a Window has a wrapper in its principal realm");
    let global_this_value = window_wrapper.shape().realm().global_environment().global_this_value();
    host_data_of(&global_this_value)
        .expect("the global this value of a Window is a WindowProxy")
        .as_ptr()
}

/// The hooks of the host class of WindowProxy objects.
static WINDOW_PROXY_HOOKS: JSHostObjectHooks = JSHostObjectHooks {
    get_prototype_of: Some(get_prototype_of),
    set_prototype_of: Some(set_prototype_of),
    is_extensible: Some(is_extensible),
    prevent_extensions: Some(prevent_extensions),
    get_own_property: Some(get_own_property),
    define_own_property: Some(define_own_property),
    has_property: None,
    get: Some(get),
    set: Some(set),
    delete_property: Some(delete_property),
    own_property_keys: Some(own_property_keys),
    is_cacheable_for_inherited_property: None,
    error_data: None,
    get_indexed_value: None,
    has_own_index: None,
    preserve_identity: None,
};

/// A WindowProxy object that a hook runs on.
#[derive(Clone, Copy)]
struct WindowProxy {
    object: Gc<Object>,
}

impl WindowProxy {
    /// # Safety
    ///
    /// `pointer` must be a live WindowProxy object that the runtime lent the hook.
    #[inline(always)]
    unsafe fn from_hook<'a>(pointer: *mut JSObject) -> (Self, &'a Vm) {
        // SAFETY: Guaranteed by the caller.
        unsafe {
            (
                Self {
                    object: object_from_abi(pointer),
                },
                vm_of_cell(pointer.cast_const().cast::<c_void>()),
            )
        }
    }

    /// The HTML::WindowProxy that the object is of, which its host data holds.
    #[inline(always)]
    fn cell(self) -> *mut c_void {
        host_data_of(&self.object)
            .expect("the object of a WindowProxy holds the WindowProxy")
            .as_ptr()
    }

    /// W's wrapper in the realm of this WindowProxy, with whether the realm is of the main world, if
    /// IsPlatformObjectSameOrigin(W) is true.
    #[inline(always)]
    fn same_origin_window(self, vm: &Vm) -> Option<(Gc<Object>, bool)> {
        // SAFETY: The WindowProxy is live.
        let window = NonNull::new(unsafe { web_html_window_proxy_same_origin_window(self.cell()) })?;
        let realm = self.object.shape().realm();
        // SAFETY: C++ returns a live Window, and a same-origin Window is in a realm of LibWeb.
        let wrapper = unsafe { wrap_wrappable_in_realm(vm, realm, window) };
        Some((wrapper, is_of_main_world(vm, realm)))
    }

    /// IsPlatformObjectSameOrigin(W).
    #[inline(always)]
    fn is_platform_object_same_origin(self) -> bool {
        // SAFETY: The WindowProxy is live.
        unsafe { web_html_window_proxy_is_same_origin(self.cell()) }
    }

    fn document_tree_child_navigable_count(self) -> u32 {
        // SAFETY: The WindowProxy is live.
        unsafe { web_html_window_proxy_document_tree_child_navigable_count(self.cell()) }
    }

    /// The active WindowProxy of children[index], where children is the sorted document-tree child navigables of W's
    /// associated Document, if index is less than children's size.
    fn document_tree_child_navigable(self, vm: &Vm, index: u32) -> Option<Value> {
        let mut active_window_proxy = core::ptr::null_mut();
        // SAFETY: The WindowProxy is live.
        unsafe { web_html_window_proxy_document_tree_child_navigable(self.cell(), index, &mut active_window_proxy) }
            .then(|| self.active_window_proxy_value(vm, active_window_proxy))
    }

    /// The active WindowProxy of the named object of W with the name P, if P is in W's document-tree child navigable
    /// target name property set.
    fn document_tree_child_navigable_target_named(self, vm: &Vm, name: &ak::Utf16FlyString) -> Option<Value> {
        let children = MarkedVec::<CppNavigable>::new(vm);
        let list = (&raw const children).cast_mut().cast();
        let mut origin: Option<Origin> = None;
        // SAFETY: The WindowProxy is live, and the list and the origin outlive the calls.
        unsafe {
            web_html_window_proxy_document_tree_child_navigables(self.cell(), list, append_navigable);
            web_html_window_proxy_window_origin(self.cell(), (&raw mut origin).cast(), on_origin);
        }
        let origin = origin.expect("C++ lends the origin");
        document_tree_child_navigable_target_name_property_set(&children.values(), &origin)
            .get(name)
            .map(|navigable| self.active_window_proxy_value(vm, navigable.active_window_proxy()))
    }

    /// The object of an active WindowProxy that C++ wrote, of the main world, as script of the wrapper world of this
    /// WindowProxy sees it, or null.
    fn active_window_proxy_value(self, vm: &Vm, active_window_proxy: *mut c_void) -> Value {
        let realm = self.object.shape().realm();
        let window_proxy = if is_of_main_world(vm, realm) {
            // SAFETY: C++ writes null or a live WindowProxy of the main world, which is in a realm of that world.
            unsafe { window_proxy_object(active_window_proxy) }
        } else {
            // SAFETY: C++ writes null or a live WindowProxy, and the realm of a WindowProxy of another world is LibWeb's.
            unsafe { window_proxy_of_realm(active_window_proxy, realm) }
        };
        let value = window_proxy.map_or(Value::NULL, |window_proxy| Value::from_object(window_proxy.wrapper()));
        verify_value_is_of_world_of_realm(vm, realm, value, "the child navigable of", &|| "WindowProxy".into());
        value
    }

    /// CrossOriginGetOwnPropertyHelper(W, P).
    fn cross_origin_get_own_property_helper(self, vm: &Vm, property_key: &PropertyKey) -> Option<PropertyDescriptor> {
        // SAFETY: The WindowProxy is live.
        let object = match NonNull::new(unsafe { web_html_window_proxy_window(self.cell()) }) {
            // NB: The map of W's wrapper in the realm of the WindowProxy holds the cross-origin property descriptors
            //     that the WindowProxy hands out, so the wrapper lives as long as W does from now on, and later
            //     accesses through the WindowProxy reuse them.
            Some(window) => {
                // SAFETY: C++ returns a live Window, and the realm of a proxy of a Window of this process is LibWeb's.
                let wrapper = unsafe { wrap_wrappable_in_realm(vm, self.object.shape().realm(), window) };
                preserve_wrapper(vm, wrapper);
                wrapper
            }
            // A Window hosted by another process uses the map of the WindowProxy object.
            None => self.object,
        };
        cross_origin_get_own_property_helper(vm, object, CrossOriginObject::Window, property_key)
    }
}

// 7.2.3.1 [[GetPrototypeOf]] ( ), https://html.spec.whatwg.org/multipage/nav-history-apis.html#windowproxy-getprototypeof
unsafe extern "C" fn get_prototype_of(object: *mut JSObject) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live object of its class.
    let (this, vm) = unsafe { WindowProxy::from_hook(object) };

    // 1. Let W be the value of the [[Window]] internal slot of this.

    // 2. If IsPlatformObjectSameOrigin(W) is true, then return ! OrdinaryGetPrototypeOf(W).
    if let Some((window, _)) = this.same_origin_window(vm) {
        return completion_into_abi(Ok(window.internal_get_prototype_of(vm).must()));
    }

    // 3. Return null.
    completion_into_abi::<Option<Gc<Object>>>(Ok(None))
}

// 7.2.3.2 [[SetPrototypeOf]] ( V ), https://html.spec.whatwg.org/multipage/nav-history-apis.html#windowproxy-setprototypeof
unsafe extern "C" fn set_prototype_of(object: *mut JSObject, prototype: *mut JSObject) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live object of its class, and null or a live prototype.
    let (this, vm) = unsafe { WindowProxy::from_hook(object) };
    let prototype = (!prototype.is_null()).then(|| {
        // SAFETY: As above.
        unsafe { object_from_abi(prototype) }
    });

    // 1. Return ! SetImmutablePrototype(this, V).
    completion_into_abi(Ok(this.object.set_immutable_prototype(vm, prototype).must()))
}

// 7.2.3.3 [[IsExtensible]] ( ), https://html.spec.whatwg.org/multipage/nav-history-apis.html#windowproxy-isextensible
unsafe extern "C" fn is_extensible(_: *mut JSObject) -> JSCompletion {
    // 1. Return true.
    completion_into_abi(Ok(true))
}

// 7.2.3.4 [[PreventExtensions]] ( ), https://html.spec.whatwg.org/multipage/nav-history-apis.html#windowproxy-preventextensions
unsafe extern "C" fn prevent_extensions(_: *mut JSObject) -> JSCompletion {
    // 1. Return false.
    completion_into_abi(Ok(false))
}

// 7.2.3.5 [[GetOwnProperty]] ( P ), https://html.spec.whatwg.org/multipage/nav-history-apis.html#windowproxy-getownproperty
unsafe extern "C" fn get_own_property(
    object: *mut JSObject,
    property_key: JSPropertyKey,
    out: *mut JSPropertyDescriptor,
) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live object of its class and a key, and a descriptor to write to.
    let ((this, vm), property_key) =
        unsafe { (WindowProxy::from_hook(object), property_key_lent_to_hook(&property_key)) };
    let descriptor = window_proxy_get_own_property(vm, this, property_key);
    if let Ok(descriptor) = &descriptor {
        // SAFETY: The runtime passes a descriptor to write to.
        unsafe { out.write(property_descriptor_for_hook(descriptor.as_ref())) };
    }
    completion_into_abi(descriptor.map(|_| ()))
}

fn window_proxy_get_own_property(
    vm: &Vm,
    this: WindowProxy,
    property_key: &PropertyKey,
) -> ThrowCompletionOr<Option<PropertyDescriptor>> {
    // 1. Let W be the value of the [[Window]] internal slot of this.

    // 2. If P is an array index property name, then:
    if property_key.is_number() {
        // 1. Let index be ! ToUint32(P).
        let index = property_key.as_number();

        // 2. Let children be the document-tree child navigables of W's associated Document.
        // 3. Let value be undefined.
        // 4. If index is less than children's size, then:
        //    1. Sort children in ascending order, with navigableA being less than navigableB if navigableA's
        //       container was inserted into W's associated Document earlier than navigableB's container was.
        //    2. Set value to children[index]'s active WindowProxy.
        let value = this.document_tree_child_navigable(vm, index);

        // 5. If value is undefined, then:
        let Some(value) = value else {
            // 1. If IsPlatformObjectSameOrigin(W) is true, then return undefined.
            if this.is_platform_object_same_origin() {
                return Ok(None);
            }

            // 2. Throw a "SecurityError" DOMException.
            return Err(cross_origin_security_error(
                vm,
                "Can't access property '{}' on cross-origin object",
                property_key,
            ));
        };

        // 6. Return PropertyDescriptor { [[Value]]: value, [[Writable]]: false, [[Enumerable]]: true,
        //    [[Configurable]]: true }.
        return Ok(Some(PropertyDescriptor {
            value: Some(value),
            writable: Some(false),
            enumerable: Some(true),
            configurable: Some(true),
            ..Default::default()
        }));
    }

    // 3. If IsPlatformObjectSameOrigin(W) is true, then return ! OrdinaryGetOwnProperty(W, P).
    // NOTE: This is a willful violation of the JavaScript specification's invariants of the essential internal methods
    //       to maintain compatibility with existing web content. See tc39/ecma262 issue #672 for more information.
    if let Some((window, _)) = this.same_origin_window(vm) {
        return window.internal_get_own_property(vm, property_key);
    }

    // 4. Let property be CrossOriginGetOwnPropertyHelper(W, P).
    let property = this.cross_origin_get_own_property_helper(vm, property_key);

    // 5. If property is not undefined, then return property.
    if property.is_some() {
        return Ok(property);
    }

    // 6. If property is undefined and P is in W's document-tree child navigable target name property set, then:
    if property_key.is_string()
        && let Some(value) = this.document_tree_child_navigable_target_named(vm, property_key.as_string())
    {
        // 1. Let value be the active WindowProxy of the named object of W with the name P.

        // 2. Return PropertyDescriptor { [[Value]]: value, [[Enumerable]]: false, [[Writable]]: false,
        //    [[Configurable]]: true }.
        // NOTE: The reason the property descriptors are non-enumerable, despite this mismatching the same-origin
        //       behavior, is for compatibility with existing web content. See issue #3183 for details.
        return Ok(Some(PropertyDescriptor {
            value: Some(value),
            writable: Some(false),
            enumerable: Some(false),
            configurable: Some(true),
            ..Default::default()
        }));
    }

    // 7. Return ? CrossOriginPropertyFallback(P).
    cross_origin_property_fallback(vm, property_key).map(Some)
}

// 7.2.3.6 [[DefineOwnProperty]] ( P, Desc ), https://html.spec.whatwg.org/multipage/nav-history-apis.html#windowproxy-defineownproperty
unsafe extern "C" fn define_own_property(
    object: *mut JSObject,
    property_key: JSPropertyKey,
    descriptor: *mut JSPropertyDescriptor,
    _: *const JSPropertyDescriptor,
) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live object of its class, a key, and a present descriptor that it may write
    //         back.
    let ((this, vm), property_key, mut property_descriptor) = unsafe {
        (
            WindowProxy::from_hook(object),
            property_key_lent_to_hook(&property_key),
            property_descriptor_lent_to_hook(&*descriptor).expect("the runtime passes a present descriptor"),
        )
    };

    // 1. Let W be the value of the [[Window]] internal slot of this.

    // 2. If IsPlatformObjectSameOrigin(W) is true, then:
    // NB: Only the steps for a P that is not an array index property name need W's wrapper.
    let same_origin_window = if property_key.is_number() {
        this.is_platform_object_same_origin().then_some(None)
    } else {
        this.same_origin_window(vm).map(|(window, _)| Some(window))
    };
    let result = if let Some(window) = same_origin_window {
        match window {
            // 1. If P is an array index property name, return false.
            None => Ok(false),
            // 2. Return ? OrdinaryDefineOwnProperty(W, P, Desc).
            // NOTE: This is a willful violation of the JavaScript specification's invariants of the essential internal
            //       methods to maintain compatibility with existing web content. See tc39/ecma262 issue #672 for more
            //       information.
            Some(window) => window.internal_define_own_property(vm, property_key, &mut property_descriptor, None),
        }
    } else {
        // 3. Throw a "SecurityError" DOMException.
        Err(cross_origin_security_error(
            vm,
            "Can't define property '{}' on cross-origin object",
            property_key,
        ))
    };
    // SAFETY: The runtime passes a descriptor that the hook may write back.
    unsafe { descriptor.write(property_descriptor_for_hook(Some(&property_descriptor))) };
    completion_into_abi(result)
}

// 7.2.3.7 [[Get]] ( P, Receiver ), https://html.spec.whatwg.org/multipage/nav-history-apis.html#windowproxy-get
unsafe extern "C" fn get(
    object: *mut JSObject,
    property_key: JSPropertyKey,
    receiver: JSValue,
    cache_metadata: *mut JSGetCacheMetadata,
    phase: u8,
) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live object of its class, a key and a receiver, and its cache metadata.
    let ((this, vm), property_key, receiver, cache_metadata) = unsafe {
        (
            WindowProxy::from_hook(object),
            property_key_lent_to_hook(&property_key),
            Value::from_raw(receiver),
            get_cache_metadata_lent_to_hook(cache_metadata),
        )
    };
    let phase = lookup_phase_lent_to_hook(phase);

    // 1. Let W be the value of the [[Window]] internal slot of this.

    // 2. Check if an access between two browsing contexts should be reported, given the current global object's
    //    browsing context, W's browsing context, P, and the current settings object.
    // FIXME: Implement this.

    // 3. If IsPlatformObjectSameOrigin(W) is true, then return ? OrdinaryGet(this, P, Receiver).
    // NOTE: this is passed rather than W as OrdinaryGet and CrossOriginGet will invoke the [[GetOwnProperty]] internal
    //       method.
    if !property_key.is_number() {
        if let Some((window, is_of_main_world)) = this.same_origin_window(vm) {
            // OPTIMIZATION: For non-index properties, [[GetOwnProperty]] and [[GetPrototypeOf]] on a same-origin
            //               WindowProxy both delegate to its Window object. Start OrdinaryGet there directly so stable
            //               accessor results and other ordinary lookup optimizations remain available.
            if !is_of_main_world {
                return completion_into_abi(window.internal_get(
                    vm,
                    property_key,
                    receiver,
                    None,
                    PropertyLookupPhase::OwnProperty,
                ));
            }
            let may_cache_lookup = vm.current_realm() == Some(this.object.shape().realm())
                && matches!(phase, PropertyLookupPhase::OwnProperty);
            let cache_metadata = if may_cache_lookup { cache_metadata } else { None };
            return completion_into_abi(window.internal_get_as_prototype_of(
                vm,
                property_key,
                receiver,
                cache_metadata,
            ));
        }
    } else if this.is_platform_object_same_origin() {
        return completion_into_abi(this.object.ordinary_get(
            vm,
            property_key,
            receiver,
            None,
            PropertyLookupPhase::OwnProperty,
        ));
    }

    // 4. Return ? CrossOriginGet(this, P, Receiver).
    // NOTE: this is passed rather than W as OrdinaryGet and CrossOriginGet will invoke the [[GetOwnProperty]] internal
    //       method.
    completion_into_abi(cross_origin_get(vm, &this.object, property_key, receiver))
}

// 7.2.3.8 [[Set]] ( P, V, Receiver ), https://html.spec.whatwg.org/multipage/nav-history-apis.html#windowproxy-set
unsafe extern "C" fn set(
    object: *mut JSObject,
    property_key: JSPropertyKey,
    value: JSValue,
    receiver: JSValue,
    _: *mut JSSetCacheMetadata,
    _: u8,
) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live object of its class, a key, a value and a receiver.
    let ((this, vm), property_key, value, receiver) = unsafe {
        (
            WindowProxy::from_hook(object),
            property_key_lent_to_hook(&property_key),
            Value::from_raw(value),
            Value::from_raw(receiver),
        )
    };

    // 1. Let W be the value of the [[Window]] internal slot of this.

    // 2. Check if an access between two browsing contexts should be reported, given the current global object's
    //    browsing context, W's browsing context, P, and the current settings object.
    // FIXME: Implement this.

    // 3. If IsPlatformObjectSameOrigin(W) is true, then:
    // NB: Only the steps for a P that is not an array index property name need W's wrapper.
    if property_key.is_number() && this.is_platform_object_same_origin() {
        // 1. If P is an array index property name, then return false.
        return completion_into_abi(Ok(false));
    }
    if !property_key.is_number()
        && let Some((window, _)) = this.same_origin_window(vm)
    {
        // 2. Return ? OrdinarySet(W, P, V, Receiver).
        return completion_into_abi(window.internal_set(
            vm,
            property_key,
            value,
            receiver,
            None,
            PropertyLookupPhase::OwnProperty,
        ));
    }

    // 4. Return ? CrossOriginSet(this, P, V, Receiver).
    // NOTE: this is passed rather than W as CrossOriginSet will invoke the [[GetOwnProperty]] internal method.
    completion_into_abi(cross_origin_set(vm, &this.object, property_key, value, receiver))
}

// 7.2.3.9 [[Delete]] ( P ), https://html.spec.whatwg.org/multipage/nav-history-apis.html#windowproxy-delete
unsafe extern "C" fn delete_property(object: *mut JSObject, property_key: JSPropertyKey) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live object of its class and a key.
    let ((this, vm), property_key) =
        unsafe { (WindowProxy::from_hook(object), property_key_lent_to_hook(&property_key)) };

    // 1. Let W be the value of the [[Window]] internal slot of this.

    // 2. If IsPlatformObjectSameOrigin(W) is true, then:
    // NB: Only the steps for a P that is not an array index property name need W's wrapper.
    if property_key.is_number() && this.is_platform_object_same_origin() {
        // 1. If P is an array index property name, then:
        // 1. Let desc be ! this.[[GetOwnProperty]](P).
        let descriptor = window_proxy_get_own_property(vm, this, property_key).must();

        // 2. If desc is undefined, then return true.
        // 3. Return false.
        return completion_into_abi(Ok(descriptor.is_none()));
    }
    if !property_key.is_number()
        && let Some((window, _)) = this.same_origin_window(vm)
    {
        // 2. Return ? OrdinaryDelete(W, P).
        return completion_into_abi(window.internal_delete(vm, property_key));
    }

    // 3. Throw a "SecurityError" DOMException.
    completion_into_abi::<bool>(Err(cross_origin_security_error(
        vm,
        "Can't delete property '{}' on cross-origin object",
        property_key,
    )))
}

// 7.2.3.10 [[OwnPropertyKeys]] ( ), https://html.spec.whatwg.org/multipage/nav-history-apis.html#windowproxy-ownpropertykeys
unsafe extern "C" fn own_property_keys(object: *mut JSObject, keys: *mut JSValueSink) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live object of its class.
    let (this, vm) = unsafe { WindowProxy::from_hook(object) };
    // SAFETY: The runtime passes the sink of the call, which roots the keys appended to it.
    let append = |key: Value| unsafe { append_to_sink_of_hook(keys, key) };

    // 1. Let W be the value of the [[Window]] internal slot of this.

    // 2. Let maxProperties be W's associated Document's document-tree child navigables's size.
    let max_properties = this.document_tree_child_navigable_count();

    // 3. Let keys be the range 0 to maxProperties, exclusive.
    for index in 0..max_properties {
        append(Value::from_string(PrimitiveString::create_from_unsigned_integer(
            vm,
            u64::from(index),
        )));
    }

    // 4. If IsPlatformObjectSameOrigin(W) is true, then return the concatenation of keys and
    //    OrdinaryOwnPropertyKeys(W).
    if let Some((window, _)) = this.same_origin_window(vm) {
        let own_keys = window.internal_own_property_keys(vm).must();
        for index in 0..own_keys.len() {
            append(own_keys.get(index).expect("the index is in bounds"));
        }
        return completion_into_abi(Ok(()));
    }

    // 5. Return the concatenation of keys and ! CrossOriginOwnPropertyKeys(W).
    cross_origin_own_property_keys(vm, CrossOriginObject::Window, append);
    completion_into_abi(Ok(()))
}
