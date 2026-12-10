/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CustomElementRegistry, https://html.spec.whatwg.org/multipage/custom-elements.html#customelementregistry, and the
//! custom element definitions that a registry holds.
//!
//! A registry holds its definitions, its when-defined promise map, its scoped document set and its flags. The elements
//! stay in C++: their custom element registries and definitions, the HTML element constructors and the custom element
//! reaction queues. custom_element_algorithms.rs upgrades them. C++ looks the definitions of a registry up and reads
//! them through the exports at the end of this module, and the registry runs the steps that walk the elements of a tree
//! through web_custom_element_registry_steps().

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, ErrorKind, ErrorType, Gc, GcRefCell, MarkedVec, Object, PropertyKey,
    Realm, Trace, Value, Vm,
};

use crate::bindings::callback::CallbackFunction;
use crate::bindings::conversions::{CppInterface, sequence_from_js, to_dom_string};
use crate::bindings::cpp_cell::{CppCell, vm_of_cell};
use crate::bindings::dom_node::DomNode;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::promise::{
    WebIdlPromise, create_promise, create_rejected_promise_from_exception, create_resolved_promise, promise_realm,
    resolve_promise,
};
use crate::bindings::realm_data::{is_of_another_world, wrapper_world_of};
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::document::{CppDocument, WeakCppDocument};
use libweb_rust::dom::node_class::NodeClassId;

unsafe extern "C" {
    /// The realm of the relevant global object of the global custom element registry of the Document, or null.
    fn web_custom_element_registry_relevant_settings_object(document: *mut c_void) -> *mut c_void;

    /// Whether the name is one that DOM::is_unknown_html_element() says the HTMLUnknownElement interface is for.
    fn web_custom_element_registry_is_unknown_html_element(name: usize) -> bool;

    /// Runs the steps that walk the elements of the tree of `node` for the registry.
    fn web_custom_element_registry_steps(
        registry: *mut c_void,
        node: *mut c_void,
        steps: RegistrySteps,
        is_scoped: bool,
    ) -> bool;

    /// Upgrades particular elements within the document given the registry, the definition, the local name and, if
    /// `name` is not 0, the name.
    fn web_custom_element_registry_upgrade_particular_elements(
        registry: *mut c_void,
        document: *mut c_void,
        definition: *mut c_void,
        local_name: usize,
        name: usize,
    );
}

/// The steps that web_custom_element_registry_steps() runs, as CustomElementRegistry.cpp numbers them.
#[repr(u8)]
#[derive(Clone, Copy)]
enum RegistrySteps {
    /// The steps of upgrade() for each shadow-including inclusive descendant of the node.
    Upgrade = 0,
    /// The steps of initialize(), which answer false if they throw a "NotSupportedError" DOMException.
    Initialize = 1,
}

/// The lifecycle callbacks of a definition, as CustomElementDefinition.h numbers them.
#[repr(u8)]
#[derive(Clone, Copy)]
#[expect(clippy::enum_variant_names, reason = "the callback names that the spec gives")]
enum LifecycleCallback {
    ConnectedCallback = 0,
    DisconnectedCallback = 1,
    ConnectedMoveCallback = 2,
    AdoptedCallback = 3,
    AttributeChangedCallback = 4,
    FormAssociatedCallback = 5,
    FormResetCallback = 6,
    FormDisabledCallback = 7,
    FormStateRestoreCallback = 8,
}

const LIFECYCLE_CALLBACK_COUNT: usize = 9;

/// The property key of the name of the lifecycle callback.
fn lifecycle_callback_name(vm: &Vm, callback: LifecycleCallback) -> &PropertyKey {
    match callback {
        LifecycleCallback::ConnectedCallback => &vm.names.connectedCallback,
        LifecycleCallback::DisconnectedCallback => &vm.names.disconnectedCallback,
        LifecycleCallback::ConnectedMoveCallback => &vm.names.connectedMoveCallback,
        LifecycleCallback::AdoptedCallback => &vm.names.adoptedCallback,
        LifecycleCallback::AttributeChangedCallback => &vm.names.attributeChangedCallback,
        LifecycleCallback::FormAssociatedCallback => &vm.names.formAssociatedCallback,
        LifecycleCallback::FormResetCallback => &vm.names.formResetCallback,
        LifecycleCallback::FormDisabledCallback => &vm.names.formDisabledCallback,
        LifecycleCallback::FormStateRestoreCallback => &vm.names.formStateRestoreCallback,
    }
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#custom-element-definition
#[derive(Trace)]
pub(crate) struct CustomElementDefinition {
    // https://html.spec.whatwg.org/multipage/custom-elements.html#concept-custom-element-definition-name
    // A name
    //     A valid custom element name
    #[gc(untraced)]
    name: Utf16FlyString,

    // https://html.spec.whatwg.org/multipage/custom-elements.html#concept-custom-element-definition-local-name
    // A local name
    //     A local name
    #[gc(untraced)]
    local_name: Utf16FlyString,

    // https://html.spec.whatwg.org/multipage/custom-elements.html#concept-custom-element-definition-constructor
    // A Web IDL CustomElementConstructor callback function type value wrapping the custom element constructor
    constructor: CallbackFunction,
    /// The function object of the constructor, which lookups by constructor compare.
    constructor_object: Gc<Object>,

    // https://html.spec.whatwg.org/multipage/custom-elements.html#concept-custom-element-definition-observed-attributes
    // A list of observed attributes
    //     A sequence<DOMString>
    #[gc(untraced)]
    observed_attributes: Vec<Utf16FlyString>,

    // https://html.spec.whatwg.org/multipage/custom-elements.html#concept-custom-element-definition-lifecycle-callbacks
    // A collection of lifecycle callbacks
    //     A map, whose keys are the strings "connectedCallback", "disconnectedCallback", "connectedMoveCallback",
    //     "adoptedCallback", "attributeChangedCallback", "formAssociatedCallback", "formDisabledCallback",
    //     "formResetCallback", and "formStateRestoreCallback".
    //     The corresponding values are either a Web IDL Function callback function type value, or null.
    //     By default the value of each entry is null.
    lifecycle_callbacks: [Option<CallbackFunction>; LIFECYCLE_CALLBACK_COUNT],

    // https://html.spec.whatwg.org/multipage/custom-elements.html#concept-custom-element-definition-construction-stack
    // A construction stack
    //     A list, initially empty, that is manipulated by the upgrade an element algorithm and the HTML element
    //     constructors. Each entry in the list will be either an element or an already constructed marker.
    // NB: None is an already constructed marker.
    construction_stack: GcRefCell<Vec<Option<CppCell>>>,

    // https://html.spec.whatwg.org/multipage/custom-elements.html#concept-custom-element-definition-form-associated
    // A form-associated boolean
    //     If this is true, user agent treats elements associated to this custom element definition as form-associated
    //     custom elements.
    #[gc(untraced)]
    form_associated: bool,

    // https://html.spec.whatwg.org/multipage/custom-elements.html#concept-custom-element-definition-disable-internals
    // A disable internals boolean
    //     Controls attachInternals().
    #[gc(untraced)]
    disable_internals: bool,

    // https://html.spec.whatwg.org/multipage/custom-elements.html#concept-custom-element-definition-disable-shadow
    // A disable shadow boolean
    //     Controls attachShadow().
    #[gc(untraced)]
    disable_shadow: bool,
}

static CUSTOM_ELEMENT_DEFINITION_CLASS: EmbedderClass<CustomElementDefinition> =
    EmbedderClass::new("CustomElementDefinition");

impl EmbedderValue for CustomElementDefinition {
    const CLASS: &'static EmbedderClass<Self> = &CUSTOM_ELEMENT_DEFINITION_CLASS;
}

impl CustomElementDefinition {
    // https://html.spec.whatwg.org/multipage/custom-elements.html#concept-custom-element-definition-constructor
    pub(crate) fn constructor(&self) -> &CallbackFunction {
        &self.constructor
    }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#concept-custom-element-definition-disable-shadow
    pub(crate) fn disable_shadow(&self) -> bool {
        self.disable_shadow
    }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#concept-custom-element-definition-name
    pub(crate) fn name(&self) -> &Utf16FlyString {
        &self.name
    }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#concept-custom-element-definition-local-name
    pub(crate) fn local_name(&self) -> &Utf16FlyString {
        &self.local_name
    }

    /// The last entry of the construction stack: None for an empty stack, Some(None) for an already constructed marker,
    /// or else the element.
    pub(crate) fn last_entry_in_construction_stack(&self) -> Option<Option<CppCell>> {
        self.construction_stack.borrow().last().cloned()
    }

    /// Replaces the last entry of the construction stack with an already constructed marker.
    pub(crate) fn replace_last_entry_in_construction_stack_with_already_constructed_marker(&self, vm: &Vm) {
        if let Some(last) = self.construction_stack.borrow_mut(vm).last_mut() {
            *last = None;
        }
    }

    /// Adds the element to the end of the construction stack.
    pub(crate) fn push_onto_construction_stack(&self, vm: &Vm, element: CppCell) {
        self.construction_stack.borrow_mut(vm).push(Some(element));
    }

    /// Removes the last entry from the end of the construction stack.
    pub(crate) fn pop_construction_stack(&self, vm: &Vm) {
        self.construction_stack.borrow_mut(vm).pop();
    }
}

pub(crate) type DefinitionRef = Gc<EmbedderCell<CustomElementDefinition>>;

/// The constructor of a definition as script of the realm gets it from the registry: the constructor itself, or
/// undefined for script of another world than that of the constructor, see CustomElementRegistry::define().
fn constructor_for_realm(vm: &Vm, realm: Gc<Realm>, constructor: Gc<Object>) -> Value {
    if is_of_another_world(vm, realm, constructor.shape().realm()) {
        return Value::UNDEFINED;
    }
    Value::from_object(constructor)
}

/// An entry of the when-defined promise map.
#[derive(Trace)]
struct WhenDefinedPromise {
    #[gc(untraced)]
    name: Utf16FlyString,
    promise: WebIdlPromise,
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#customelementregistry
#[derive(Trace)]
pub(crate) struct CustomElementRegistry {
    /// The Document whose custom element registry this is, for a global registry, whose relevant global object is the
    /// Window of the Document.
    global_document: Option<CppDocument>,

    // https://html.spec.whatwg.org/multipage/custom-elements.html#is-scoped
    // Every CustomElementRegistry has an is scoped, a boolean, initially false.
    #[gc(untraced)]
    is_scoped: bool,

    // https://html.spec.whatwg.org/multipage/custom-elements.html#scoped-document-set
    // Every CustomElementRegistry has a scoped document set, a set of Document objects, initially « ».
    // NB: This is a "weak set", see https://github.com/whatwg/html/issues/12092#issuecomment-3769252677
    // NB: Keep association order when defining elements across documents.
    #[gc(untraced)]
    scoped_documents: RefCell<Vec<WeakCppDocument>>,

    // https://html.spec.whatwg.org/multipage/custom-elements.html#custom-element-definition-set
    // Every CustomElementRegistry has a custom element definition set, a set of custom element definitions,
    // initially « ». Lookup of items in this set uses their name, local name, or constructor.
    custom_element_definitions: GcRefCell<Vec<DefinitionRef>>,

    // https://html.spec.whatwg.org/multipage/custom-elements.html#element-definition-is-running
    // Every CustomElementRegistry also has an element definition is running boolean which is used to prevent
    // reentrant invocations of element definition. It is initially false.
    #[gc(untraced)]
    element_definition_is_running: Cell<bool>,

    // https://html.spec.whatwg.org/multipage/custom-elements.html#when-defined-promise-map
    // Every CustomElementRegistry also has a when-defined promise map, mapping valid custom element names to
    // promises. It is used to implement the whenDefined() method.
    when_defined_promise_map: GcRefCell<Vec<WhenDefinedPromise>>,
}

impl Wrappable for CustomElementRegistry {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        let document = self.global_document.as_ref()?;
        // SAFETY: The Document is live, and LibWeb returns a live settings object or null.
        let settings_object = unsafe { web_custom_element_registry_relevant_settings_object(document.as_ptr()) };
        if settings_object.is_null() {
            return None;
        }
        // SAFETY: LibWeb returned a live settings object.
        Some(unsafe { CppEnvironmentSettingsObject::from_raw(settings_object) }.realm())
    }
}

/// Whether the name is a valid custom element name, https://html.spec.whatwg.org/multipage/custom-elements.html#valid-custom-element-name
fn is_valid_custom_element_name(name: &Utf16String) -> bool {
    libweb_rust::dom::shadow_root::is_valid_custom_element_name_units(name.as_units())
}

fn is_valid_custom_element_fly_name(name: &Utf16FlyString) -> bool {
    libweb_rust::dom::shadow_root::is_valid_custom_element_name_units(name.as_units())
}

/// The message of an exception: the name between the prefix and the suffix.
fn message(prefix: &str, name: &[u16], suffix: &str) -> Utf16String {
    let units: Vec<u16> = prefix
        .encode_utf16()
        .chain(name.iter().copied())
        .chain(suffix.encode_utf16())
        .collect();
    Utf16String::from_utf16(&units)
}

/// The Node that the wrapper wraps.
fn node_pointer(root: &CppInterface) -> *mut c_void {
    let node =
        DomNode::of_wrapper(&root.wrapper(), NodeClassId::Node).expect("the bindings converted the value to a Node");
    node.as_ptr()
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#elementdefinitionoptions
pub(crate) struct ElementDefinitionOptions {
    pub(crate) extends: Option<Utf16String>,
}

impl CustomElementRegistry {
    fn create(vm: &Vm, global_document: Option<CppDocument>, is_scoped: bool) -> Ref<Self> {
        allocate(vm, |_| Self {
            global_document,
            is_scoped,
            scoped_documents: RefCell::new(Vec::new()),
            custom_element_definitions: GcRefCell::new(Vec::new()),
            element_definition_is_running: Cell::new(false),
            when_defined_promise_map: GcRefCell::new(Vec::new()),
        })
    }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#dom-customelementregistry
    pub(crate) fn construct(cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Self>> {
        // The new CustomElementRegistry() constructor steps are to set this's is scoped to true.
        Ok(Self::create(cx.vm(), None, true))
    }

    fn definition_with_name(&self, name: &Utf16FlyString) -> Option<DefinitionRef> {
        // NB: A definition's name is a valid custom element name, which is never empty, so equal names have the same
        //     identity.
        let name = name.raw_identity();
        self.custom_element_definitions
            .borrow()
            .iter()
            .find(|definition| definition.name.raw_identity() == name)
            .copied()
    }

    pub(crate) fn definition_with_constructor(&self, constructor: Gc<Object>) -> Option<DefinitionRef> {
        self.custom_element_definitions
            .borrow()
            .iter()
            .find(|definition| definition.constructor_object == constructor)
            .copied()
    }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#dom-customelementregistry-define
    pub(crate) fn define(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        name: Utf16String,
        constructor: CallbackFunction,
        options: ElementDefinitionOptions,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();
        let constructor_object = constructor.callback_object();

        // AD-HOC: Custom elements are those of the main world, whose parser and DOM operations construct them and call
        //         their callbacks, and whose script gets their constructors. Script of another world cannot define one,
        //         which would hand the main world a constructor of that world.
        if !wrapper_world_of(vm, cx.realm()).is_main_world() {
            return Err(Exception::Dom(
                "NotSupportedError",
                Utf16String::from_utf8("Cannot define a custom element in a world other than the main one"),
            ));
        }

        // 1. If IsConstructor(constructor) is false, then throw a TypeError.
        let constructor_value = Value::from_object(constructor_object);
        if !constructor_value.is_constructor() {
            return Err(vm
                .throw_completion::<()>(ErrorKind::TypeError, ErrorType::NotAConstructor, &[&constructor_value])
                .unwrap_err()
                .into());
        }

        // 2. If name is not a valid custom element name, then throw a "SyntaxError" DOMException.
        if !is_valid_custom_element_name(&name) {
            return Err(Exception::Dom(
                "SyntaxError",
                message("'", &name.to_utf16(), "' is not a valid custom element name"),
            ));
        }

        // 3. If this's custom element definition set contains an item with name name, then throw a
        //    "NotSupportedError" DOMException.
        let name = Utf16FlyString::from_utf16_string(&name);
        if this.definition_with_name(&name).is_some() {
            return Err(Exception::Dom(
                "NotSupportedError",
                message("A custom element with name '", &name.to_utf16(), "' is already defined"),
            ));
        }

        // 4. If this's custom element definition set contains an item with constructor constructor, then throw a
        //    "NotSupportedError" DOMException.
        if this.definition_with_constructor(constructor_object).is_some() {
            return Err(Exception::Dom(
                "NotSupportedError",
                Utf16String::from_utf8("The given constructor is already in use by another custom element"),
            ));
        }

        // 5. Let localName be name.
        let mut local_name = name.clone();

        // 6. Let extends be options["extends"] if it exists; otherwise null.
        // 7. If extends is not null:
        if let Some(extends) = options.extends {
            let extends = Utf16FlyString::from_utf16_string(&extends);
            // 1. If this's is scoped is true, then throw a "NotSupportedError" DOMException.
            if this.is_scoped {
                return Err(Exception::Dom(
                    "NotSupportedError",
                    Utf16String::from_utf8("Cannot define a custom element that extends another in a scoped registry"),
                ));
            }

            // 2. If extends is a valid custom element name, then throw a "NotSupportedError" DOMException.
            if is_valid_custom_element_fly_name(&extends) {
                return Err(Exception::Dom(
                    "NotSupportedError",
                    message(
                        "'",
                        &extends.to_utf16(),
                        "' is a custom element name, only non-custom elements can be extended",
                    ),
                ));
            }

            // 3. If the element interface for extends and the HTML namespace is HTMLUnknownElement (e.g., if extends
            //    does not indicate an element definition in this specification), then throw a "NotSupportedError"
            //    DOMException.
            // SAFETY: The name is live for the call.
            if unsafe { web_custom_element_registry_is_unknown_html_element(extends.raw_identity()) } {
                return Err(Exception::Dom(
                    "NotSupportedError",
                    message("'", &extends.to_utf16(), "' is an unknown HTML element"),
                ));
            }

            // 4. Set localName to extends.
            local_name = extends;
        }

        // 8. If this's element definition is running is true, then throw a "NotSupportedError" DOMException.
        if this.element_definition_is_running.get() {
            return Err(Exception::Dom(
                "NotSupportedError",
                Utf16String::from_utf8("Cannot recursively define custom elements"),
            ));
        }

        // 9. Set this's element definition is running to true.
        this.element_definition_is_running.set(true);

        // 10. Let formAssociated be false.
        // 11. Let disableInternals be false.
        // 12. Let disableShadow be false.
        // 13. Let observedAttributes be an empty sequence<DOMString>.
        // 14. Run the following steps while catching any exceptions:
        let attributes = definition_attributes_from_constructor(vm, constructor_object);

        //     Then, regardless of whether the above steps threw an exception or not: set this's element definition is
        //     running to false.
        this.element_definition_is_running.set(false);

        //     Finally, if the steps threw an exception, rethrow that exception.
        let attributes = attributes?;

        // 15. Let definition be a new custom element definition with name name, local name localName, constructor
        //     constructor, observed attributes observedAttributes, lifecycle callbacks lifecycleCallbacks,
        //     form-associated formAssociated, disable internals disableInternals, and disable shadow disableShadow.
        let definition = CUSTOM_ELEMENT_DEFINITION_CLASS.allocate(vm, |_| CustomElementDefinition {
            name: name.clone(),
            local_name: local_name.clone(),
            constructor,
            constructor_object,
            observed_attributes: attributes.observed_attributes,
            lifecycle_callbacks: attributes.lifecycle_callbacks,
            construction_stack: GcRefCell::new(Vec::new()),
            form_associated: attributes.form_associated,
            disable_internals: attributes.disable_internals,
            disable_shadow: attributes.disable_shadow,
        });

        // 16. Append definition to this's custom element definition set.
        this.custom_element_definitions.borrow_mut(vm).push(definition);

        let registry = cell_into_abi(*this);
        let definition_pointer = definition.as_ptr().cast::<c_void>();

        // 17. If this's is scoped is true, then for each document of this's scoped document set: upgrade particular
        //     elements within a document given this, document, definition, and localName.
        if this.is_scoped {
            let documents = MarkedVec::new(vm);
            for document in this.scoped_documents.borrow().iter().filter_map(WeakCppDocument::get) {
                documents.push(document);
            }
            for document in documents.values().iter() {
                // SAFETY: The registry, the document and the definition are live, and the local name is live for the
                //         call.
                unsafe {
                    web_custom_element_registry_upgrade_particular_elements(
                        registry,
                        document.as_ptr(),
                        definition_pointer,
                        local_name.raw_identity(),
                        0,
                    );
                }
            }
        }
        // 18. Otherwise, upgrade particular elements within a document given this, this's relevant global object's
        //     associated Document, definition, localName, and name.
        else {
            let document = this.global_document.as_ref().expect("a global registry has a document");
            // SAFETY: The registry, the document and the definition are live, and the names are live for the call.
            unsafe {
                web_custom_element_registry_upgrade_particular_elements(
                    registry,
                    document.as_ptr(),
                    definition_pointer,
                    local_name.raw_identity(),
                    name.raw_identity(),
                );
            }
        }

        // 19. If this's when-defined promise map[name] exists:
        // NB: The map holds a promise for each world that asked, see when_defined().
        let promises = MarkedVec::new(vm);
        this.when_defined_promise_map.borrow_mut(vm).retain(|entry| {
            if entry.name != name {
                return true;
            }
            promises.push(entry.promise);
            false
        });
        for promise in promises.values().iter() {
            // 1. Resolve this's when-defined promise map[name] with constructor.
            // 2. Remove this's when-defined promise map[name].
            resolve_promise(
                vm,
                *promise,
                constructor_for_realm(vm, promise_realm(*promise), constructor_object),
            );
        }

        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#dom-customelementregistry-get
    pub(crate) fn get(&self, cx: &BrandedCallContext<'_>, name: Utf16String) -> WebIdlResult<Option<CallbackFunction>> {
        // 1. If this's custom element definition set contains an item with name name, then return that item's
        //    constructor.
        // 2. Return undefined.
        // AD-HOC: Script of another world than that of the constructor gets undefined, see define().
        let name = Utf16FlyString::from_utf16_string(&name);
        Ok(self
            .definition_with_name(&name)
            .filter(|definition| {
                !is_of_another_world(cx.vm(), cx.realm(), definition.constructor_object.shape().realm())
            })
            .map(|definition| definition.constructor.clone()))
    }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#dom-customelementregistry-getname
    pub(crate) fn get_name(
        &self,
        _: &BrandedCallContext<'_>,
        constructor: CallbackFunction,
    ) -> WebIdlResult<Option<Utf16String>> {
        // 1. If this's custom element definition set contains an item with constructor constructor, then return that
        //    item's name.
        // 2. Return null.
        Ok(self
            .definition_with_constructor(constructor.callback_object())
            .map(|definition| Utf16String::from(&definition.name)))
    }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#dom-customelementregistry-whendefined
    pub(crate) fn when_defined<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        name: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(StoredPromise::from(self.when_defined_steps(cx, name)?).load(cx))
    }

    fn when_defined_steps(&self, cx: &BrandedCallContext<'_>, name: Utf16String) -> WebIdlResult<WebIdlPromise> {
        let vm = cx.vm();

        // 1. If name is not a valid custom element name, then return a promise rejected with a "SyntaxError"
        //    DOMException.
        if !is_valid_custom_element_name(&name) {
            return Ok(create_rejected_promise_from_exception(
                vm,
                cx.realm(),
                Exception::Dom(
                    "SyntaxError",
                    message("'", &name.to_utf16(), "' is not a valid custom element name"),
                ),
            ));
        }

        // 2. If this's custom element definition set contains an item with name name, then return a promise resolved
        //    with that item's constructor.
        let name = Utf16FlyString::from_utf16_string(&name);
        if let Some(definition) = self.definition_with_name(&name) {
            return Ok(create_resolved_promise(
                vm,
                cx.realm(),
                constructor_for_realm(vm, cx.realm(), definition.constructor_object),
            ));
        }

        // 3. If this's when-defined promise map[name] does not exist, then set this's when-defined promise map[name] to
        //    a new promise.
        // AD-HOC: The map holds a promise for each world that asks, as script of one world must not get the promise of
        //         another.
        let existing = self
            .when_defined_promise_map
            .borrow()
            .iter()
            .find(|entry| entry.name == name && !is_of_another_world(vm, cx.realm(), promise_realm(entry.promise)))
            .map(|entry| entry.promise);
        let promise = match existing {
            Some(promise) => promise,
            None => {
                let promise = create_promise(vm, cx.realm());
                self.when_defined_promise_map
                    .borrow_mut(vm)
                    .push(WhenDefinedPromise { name, promise });
                promise
            }
        };

        // 4. Return this's when-defined promise map[name].
        Ok(promise)
    }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#dom-customelementregistry-upgrade
    pub(crate) fn upgrade(this: &Ref<Self>, _: &BrandedCallContext<'_>, root: CppInterface) -> WebIdlResult<()> {
        // 1. For each shadow-including inclusive descendant candidate of root, in shadow-including tree order:
        // SAFETY: The registry and the root are live.
        unsafe {
            web_custom_element_registry_steps(
                cell_into_abi(*this),
                node_pointer(&root),
                RegistrySteps::Upgrade,
                this.is_scoped,
            );
        }
        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#dom-customelementregistry-initialize
    pub(crate) fn initialize(this: &Ref<Self>, _: &BrandedCallContext<'_>, root: CppInterface) -> WebIdlResult<()> {
        // 1. If this's is scoped is false and either root is a Document node or root's node document's custom element
        //    registry is not this, then throw a "NotSupportedError" DOMException.
        // SAFETY: The registry and the root are live.
        let initialized = unsafe {
            web_custom_element_registry_steps(
                cell_into_abi(*this),
                node_pointer(&root),
                RegistrySteps::Initialize,
                this.is_scoped,
            )
        };
        if !initialized {
            return Err(Exception::Dom(
                "NotSupportedError",
                Utf16String::from_utf8(
                    "CustomElementRegistry must either be scoped or the document's custom element registry.",
                ),
            ));
        }
        Ok(())
    }
}

/// What step 14 of define() finds on the constructor.
struct DefinitionAttributes {
    observed_attributes: Vec<Utf16FlyString>,
    lifecycle_callbacks: [Option<CallbackFunction>; LIFECYCLE_CALLBACK_COUNT],
    form_associated: bool,
    disable_internals: bool,
    disable_shadow: bool,
}

/// Step 14 of https://html.spec.whatwg.org/multipage/custom-elements.html#dom-customelementregistry-define
fn definition_attributes_from_constructor(
    vm: &Vm,
    constructor: Gc<Object>,
) -> libjs_rust::api::ThrowCompletionOr<DefinitionAttributes> {
    let mut attributes = DefinitionAttributes {
        observed_attributes: Vec::new(),
        lifecycle_callbacks: Default::default(),
        form_associated: false,
        disable_internals: false,
        disable_shadow: false,
    };

    // 1. Let prototype be ? Get(constructor, "prototype").
    let prototype_value = constructor.get(vm, &vm.names.prototype)?;

    // 2. If prototype is not an Object, then throw a TypeError exception.
    if !prototype_value.is_object() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&prototype_value]);
    }
    let prototype = prototype_value.as_object();

    // 3. Let lifecycleCallbacks be the ordered map «[ "connectedCallback" → null, "disconnectedCallback" → null,
    //    "connectedMoveCallback" → null, "adoptedCallback" → null, "attributeChangedCallback" → null ]».
    // 4. For each callbackName of the keys of lifecycleCallbacks:
    for callback_name in [
        LifecycleCallback::ConnectedCallback,
        LifecycleCallback::DisconnectedCallback,
        LifecycleCallback::ConnectedMoveCallback,
        LifecycleCallback::AdoptedCallback,
        LifecycleCallback::AttributeChangedCallback,
    ] {
        // 1. Let callbackValue be ? Get(prototype, callbackName).
        let callback_value = prototype.get(vm, lifecycle_callback_name(vm, callback_name))?;

        // 2. If callbackValue is not undefined, then set lifecycleCallbacks[callbackName] to the result of converting
        //    callbackValue to the Web IDL Function callback type.
        if !callback_value.is_undefined() {
            attributes.lifecycle_callbacks[callback_name as usize] =
                Some(CallbackFunction::from_js(vm, callback_value)?);
        }
    }

    // 5. If lifecycleCallbacks["attributeChangedCallback"] is not null:
    if attributes.lifecycle_callbacks[LifecycleCallback::AttributeChangedCallback as usize].is_some() {
        // 1. Let observedAttributesIterable be ? Get(constructor, "observedAttributes").
        let observed_attributes_iterable = constructor.get(vm, &vm.names.observedAttributes)?;

        // 2. If observedAttributesIterable is not undefined, then set observedAttributes to the result of converting
        //    observedAttributesIterable to a sequence<DOMString>. Rethrow any exceptions from the conversion.
        if !observed_attributes_iterable.is_undefined() {
            attributes.observed_attributes = sequence_from_js(vm, observed_attributes_iterable, Vec::new(), |next| {
                if next.is_string() {
                    return Ok(Utf16FlyString::from_utf16_string(&next.as_string().utf16_string()));
                }
                Ok(Utf16FlyString::from_utf16_string(&to_dom_string(vm, next)?))
            })?;
        }
    }

    // 6. Let disabledFeatures be an empty sequence<DOMString>.
    // 7. Let disabledFeaturesIterable be ? Get(constructor, "disabledFeatures").
    let disabled_features_iterable = constructor.get(vm, &vm.names.disabledFeatures)?;

    // 8. If disabledFeaturesIterable is not undefined, then set disabledFeatures to the result of converting
    //    disabledFeaturesIterable to a sequence<DOMString>. Rethrow any exceptions from the conversion.
    let disabled_features: Vec<Utf16String> = if disabled_features_iterable.is_undefined() {
        Vec::new()
    } else {
        sequence_from_js(vm, disabled_features_iterable, Vec::new(), |next| {
            to_dom_string(vm, next)
        })?
    };

    // 9. If disabledFeatures contains "internals", then set disableInternals to true.
    attributes.disable_internals = disabled_features
        .iter()
        .any(|feature| *feature == Utf16String::from_ascii(b"internals"));

    // 10. If disabledFeatures contains "shadow", then set disableShadow to true.
    attributes.disable_shadow = disabled_features
        .iter()
        .any(|feature| *feature == Utf16String::from_ascii(b"shadow"));

    // 11. Let formAssociatedValue be ? Get( constructor, "formAssociated").
    let form_associated_value = constructor.get(vm, &vm.names.formAssociated)?;

    // 12. Set formAssociated to the result of converting formAssociatedValue to a boolean.
    attributes.form_associated = form_associated_value.to_boolean();

    // 13. If formAssociated is true, then for each callbackName of « "formAssociatedCallback", "formResetCallback",
    //     "formDisabledCallback", "formStateRestoreCallback" »:
    if attributes.form_associated {
        for callback_name in [
            LifecycleCallback::FormAssociatedCallback,
            LifecycleCallback::FormResetCallback,
            LifecycleCallback::FormDisabledCallback,
            LifecycleCallback::FormStateRestoreCallback,
        ] {
            // 1. Let callbackValue be ? Get(prototype, callbackName).
            let callback_value = prototype.get(vm, lifecycle_callback_name(vm, callback_name))?;

            // 2. If callbackValue is not undefined, then set lifecycleCallbacks[callbackName] to the result of
            //    converting callbackValue to the Web IDL Function callback type.
            if !callback_value.is_undefined() {
                attributes.lifecycle_callbacks[callback_name as usize] =
                    Some(CallbackFunction::from_js(vm, callback_value)?);
            }
        }
    }

    Ok(attributes)
}

/// The definition whose cell C++ lends.
///
/// # Safety
///
/// `definition` must be the live cell of a custom element definition.
pub(crate) unsafe fn definition_from_abi<'a>(definition: *mut c_void) -> &'a CustomElementDefinition {
    let definition =
        NonNull::new(definition.cast::<EmbedderCell<CustomElementDefinition>>()).expect("C++ passes a definition");
    // SAFETY: Guaranteed by the caller.
    unsafe { definition.as_ref() }
}

/// A new global custom element registry of the Document.
///
/// # Safety
///
/// `document` must be a live Document.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_custom_element_registry_create_global(document: *mut c_void) -> *mut c_void {
    // SAFETY: The caller passes a live Document.
    let vm = unsafe { vm_of_cell(document) };
    // SAFETY: The caller passes a live Document.
    let document = unsafe { CppDocument::from_raw(document) };
    cell_into_abi(CustomElementRegistry::create(vm, Some(document), false))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_custom_element_registry_is_scoped(registry: &InterfaceCell) -> bool {
    registry.implementation::<CustomElementRegistry>().is_scoped
}

/// Appends the Document to the scoped document set of the registry.
///
/// # Safety
///
/// `document` must be a live Document.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_custom_element_registry_append_scoped_document(
    registry: &InterfaceCell,
    document: *mut c_void,
) {
    let vm = registry.vm();
    let registry = registry.implementation::<CustomElementRegistry>();
    // NB: The set is weak, so the documents that are gone leave it here.
    let mut documents = registry.scoped_documents.borrow_mut();
    let mut contains = false;
    documents.retain(|existing| match existing.get() {
        Some(existing) => {
            contains |= existing.as_ptr() == document;
            true
        }
        None => false,
    });
    if !contains {
        // SAFETY: The caller passes a live Document.
        documents.push(unsafe { CppDocument::from_raw(document) }.downgrade(vm));
    }
}

/// The definition in the custom element definition set of the registry with the name and the local name, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_custom_element_registry_definition_with_name_and_local_name(
    registry: &InterfaceCell,
    name: LentUtf16FlyString<'_>,
    local_name: LentUtf16FlyString<'_>,
) -> *mut c_void {
    let name = name.raw_identity();
    let local_name = local_name.raw_identity();
    registry
        .implementation::<CustomElementRegistry>()
        .custom_element_definitions
        .borrow()
        .iter()
        .find(|definition| definition.name.raw_identity() == name && definition.local_name.raw_identity() == local_name)
        .map_or(core::ptr::null_mut(), |definition| definition.as_ptr().cast())
}

/// The names of a definition that C++ asks for, as CustomElementDefinition.cpp numbers them.
#[repr(u8)]
#[derive(Clone, Copy)]
#[expect(dead_code, reason = "C++ passes the variants")]
pub(crate) enum DefinitionName {
    Name = 0,
    LocalName = 1,
}

/// The name or the local name of the definition, as a raw AK::Utf16FlyString that it lends.
///
/// # Safety
///
/// `definition` must be the live cell of a custom element definition.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_custom_element_definition_name(
    definition: *mut c_void,
    which: DefinitionName,
) -> usize {
    // SAFETY: Guaranteed by the caller.
    let definition = unsafe { definition_from_abi(definition) };
    match which {
        DefinitionName::Name => definition.name.raw_identity(),
        DefinitionName::LocalName => definition.local_name.raw_identity(),
    }
}

/// The WebIDL::CallbackType of the constructor of the definition if `which` is 0, or else of its lifecycle callback
/// that `which` - 1 numbers, or null.
///
/// # Safety
///
/// `definition` must be the live cell of a custom element definition.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_custom_element_definition_callback(
    definition: *mut c_void,
    which: u8,
) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let definition = unsafe { definition_from_abi(definition) };
    match which {
        0 => definition.constructor.as_ptr(),
        _ => definition.lifecycle_callbacks[usize::from(which) - 1]
            .as_ref()
            .map_or(core::ptr::null_mut(), CallbackFunction::as_ptr),
    }
}

/// The flags of a definition that C++ asks for, as CustomElementDefinition.cpp numbers them.
#[repr(u8)]
#[derive(Clone, Copy)]
#[expect(dead_code, reason = "C++ passes the variants")]
pub(crate) enum DefinitionFlag {
    FormAssociated = 0,
    DisableInternals = 1,
    DisableShadow = 2,
}

/// # Safety
///
/// `definition` must be the live cell of a custom element definition.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_custom_element_definition_flag(
    definition: *mut c_void,
    which: DefinitionFlag,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let definition = unsafe { definition_from_abi(definition) };
    match which {
        DefinitionFlag::FormAssociated => definition.form_associated,
        DefinitionFlag::DisableInternals => definition.disable_internals,
        DefinitionFlag::DisableShadow => definition.disable_shadow,
    }
}

/// Whether the observed attributes of the definition contain the attribute name.
///
/// # Safety
///
/// `definition` must be the live cell of a custom element definition.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_custom_element_definition_observes_attribute(
    definition: *mut c_void,
    attribute_name: LentUtf16FlyString<'_>,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let definition = unsafe { definition_from_abi(definition) };
    let attribute_name = attribute_name.raw_identity();
    definition
        .observed_attributes
        .iter()
        .any(|observed| observed.raw_identity() == attribute_name)
}
