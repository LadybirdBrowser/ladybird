/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2020-2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Creating an element, https://dom.spec.whatwg.org/#concept-create-element.

use core::ptr::NonNull;

use super::attributes::release_qualified_name;
use super::element_core::ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY;
use super::element_interface::html_element_interface;
use super::element_interface::mathml_element_interface;
use super::element_interface::svg_element_interface;
use super::element_objects::create_element_of_class;
use super::node::NodeCell;
use super::node_class::NodeClassId;
use super::node_ref::NodeRef;
use super::prefix::CUSTOM_ELEMENT_STATE_FAILED;
use super::prefix::CUSTOM_ELEMENT_STATE_UNCUSTOMIZED;
use super::prefix::CUSTOM_ELEMENT_STATE_UNDEFINED;
use super::qualified_name;
use super::qualified_name::QualifiedNameImpl;
use super::shadow_root::is_valid_custom_element_name;
use super::strings::units_contain_ascii;
use crate::html::custom_element_registry::CustomElementDefinition;
use crate::html::custom_element_registry::CustomElementRegistry;
use crate::html::custom_element_registry::RawCustomElementDefinition;
use crate::html::custom_element_registry::RawCustomElementRegistry;
use crate::html::custom_element_registry::look_up_a_custom_element_definition;
use crate::html::custom_element_registry::look_up_a_custom_element_registry;
use crate::html::custom_element_registry::set_custom_element_registry;
use crate::namespace;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    /// Sets the is value of `element` to the interned string whose raw word is `is`.
    fn web_dom_element_set_is_value(element: NonNull<NodeCell>, is: usize);
    /// Sets the custom element state of `element` to "failed".
    fn web_dom_element_set_custom_element_state_to_failed(element: NonNull<NodeCell>);
    fn web_dom_element_enqueue_a_custom_element_upgrade_reaction(
        element: NonNull<NodeCell>,
        definition: RawCustomElementDefinition,
    );

    // NB: These are exports of the Rust bindings, see Bindings/Rust/src/html/custom_element_algorithms.rs, which
    //     build.rs leaves out of the header for C++. Both run script.
    fn web_html_upgrade_an_element_and_report(element: &NodeCell, definition: CustomElementDefinition) -> bool;
    fn web_html_construct_autonomous_custom_element_and_report(
        document: &NodeCell,
        local_name: usize,
        prefix: usize,
        registry: RawCustomElementRegistry,
        definition: CustomElementDefinition,
    ) -> Option<NonNull<NodeCell>>;
}

/// The custom element registry to create an element with.
#[derive(Clone, Copy)]
pub(crate) enum ElementRegistry {
    /// The custom element registry of the document the element is created in, which is a global one.
    /// OPTIMIZATION: An element with this registry has a flag for it in place of keeping the registry.
    GlobalRegistryOfDocument,
    /// Another registry, or null.
    Other(Option<CustomElementRegistry>),
}

impl ElementRegistry {
    /// `registry`, to create an element in `document` with.
    pub(crate) fn new(document: NodeRef, registry: Option<CustomElementRegistry>) -> Self {
        // NB: This is the test of Element::set_custom_element_registry().
        if registry.is_some()
            && document.document_core().custom_element_registry_is_global()
            && registry == CustomElementRegistry::of_document(document)
        {
            return Self::GlobalRegistryOfDocument;
        }
        Self::Other(registry)
    }

    /// The result of looking up a custom element registry given `document`, to create an element in it with.
    pub(crate) fn of_document(document: NodeRef) -> Self {
        if document.document_core().custom_element_registry_is_global() {
            return Self::GlobalRegistryOfDocument;
        }
        Self::Other(CustomElementRegistry::of_document(document))
    }

    /// The result of looking up a custom element registry given `node`, to create an element in `document` with.
    pub(crate) fn look_up(document: NodeRef, node: NodeRef) -> Self {
        // OPTIMIZATION: An element with the global registry of its document has a flag for it.
        if node.document() == document
            && let Some(element) = node.element_core()
            && element.flags() & ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY != 0
        {
            return Self::of_effective_global_registry(document);
        }
        Self::new(document, look_up_a_custom_element_registry(node))
    }

    /// The effective global custom element registry of `document`, to create an element in it with.
    /// https://dom.spec.whatwg.org/#effective-global-custom-element-registry
    pub(crate) fn of_effective_global_registry(document: NodeRef) -> Self {
        // A document document's effective global custom element registry is:

        // 1. If document's custom element registry is a global custom element registry, then return document's custom
        //    element registry.
        if document.document_core().custom_element_registry_is_global() {
            return Self::GlobalRegistryOfDocument;
        }

        // 2. Return null.
        Self::Other(None)
    }

    /// The registry itself, where this is for creating an element in `document`.
    pub(crate) fn registry(self, document: NodeRef) -> Option<CustomElementRegistry> {
        match self {
            Self::GlobalRegistryOfDocument => CustomElementRegistry::of_document(document),
            Self::Other(registry) => registry,
        }
    }
}

/// Calls `steps` with the parts of the name whose local name, prefix and namespace are `local_name`, `prefix` and
/// `namespace`, and holds a reference to them meanwhile.
pub(crate) fn with_qualified_name<R>(
    main_thread: &mut MainThread<'_>,
    local_name: &ak::Utf16FlyString,
    prefix: Option<&ak::Utf16FlyString>,
    namespace: Option<&ak::Utf16FlyString>,
    steps: impl FnOnce(&mut MainThread<'_>, &QualifiedNameImpl) -> R,
) -> R {
    let raw = |string: Option<&ak::Utf16FlyString>| string.map_or(0, ak::Utf16FlyString::raw_identity);
    // SAFETY: The strings are live for the call.
    let name = unsafe { qualified_name::ensure(main_thread, local_name.raw_identity(), raw(prefix), raw(namespace)) };
    // SAFETY: The reference taken above keeps the parts alive.
    let result = steps(main_thread, unsafe { name.as_ref() });
    release_qualified_name(main_thread, name);
    result
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#enqueue-a-custom-element-upgrade-reaction
/// Runs no script.
fn enqueue_a_custom_element_upgrade_reaction(element: NodeRef, definition: CustomElementDefinition) {
    // SAFETY: The element and the definition are live.
    unsafe {
        web_dom_element_enqueue_a_custom_element_upgrade_reaction(
            NonNull::from(element.cell()),
            Some(definition).into(),
        );
    }
}

/// https://dom.spec.whatwg.org/#create-an-element-internal
fn create_an_element_internal(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    interface: NodeClassId,
    name: &QualifiedNameImpl,
    state: u8,
    is: Option<&ak::Utf16FlyString>,
    registry: ElementRegistry,
) -> NodeRef {
    // 1. Let element be a new element that implements interface, with namespace set to namespace, namespace prefix set
    //    to prefix, local name set to localName, custom element registry set to registry, custom element state set to
    //    state, custom element definition set to null, is value set to is, and node document set to document.
    // OPTIMIZATION: The element is made with its custom element state, and with the flag that stands for the document's
    //               global registry where that is its registry. Any other registry and an is value are kept in the rare
    //               data of the element, so they are only set where there is one.
    let flags = match registry {
        ElementRegistry::GlobalRegistryOfDocument => ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY,
        ElementRegistry::Other(_) => 0,
    };
    let element = create_element_of_class(main_thread, document, interface, name, flags, state);
    if let ElementRegistry::Other(Some(registry)) = registry {
        set_custom_element_registry(element, Some(registry));
    }
    if let Some(is) = is {
        // SAFETY: The element and the string are live.
        unsafe { web_dom_element_set_is_value(NonNull::from(element.cell()), is.raw_identity()) };
    }

    // 2. Assert: element's attribute list is empty.
    // NB: A new element has no attributes.

    // 3. Return element.
    element
}

/// Creates an element in the HTML namespace as [`create_an_element`] does, where its name has no prefix and is not a
/// valid custom element name, and there is no is value, so that no custom element definition applies to it. `interface`
/// is the element interface for the name.
pub(crate) fn create_an_uncustomized_html_element(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    interface: NodeClassId,
    name: &QualifiedNameImpl,
    registry: ElementRegistry,
) -> NodeRef {
    create_an_element_internal(
        main_thread,
        document,
        interface,
        name,
        CUSTOM_ELEMENT_STATE_UNCUSTOMIZED,
        None,
        registry,
    )
}

/// https://dom.spec.whatwg.org/#concept-create-element
///
/// `name` is localName, namespace and prefix. Runs script where `synchronous_custom_elements` is set and a custom
/// element definition applies. The caller keeps `registry` alive.
pub(crate) fn create_an_element(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    name: &QualifiedNameImpl,
    is: Option<&ak::Utf16FlyString>,
    synchronous_custom_elements: bool,
    registry: ElementRegistry,
) -> NodeRef {
    // NB: Equal interned strings have the same raw word.
    let namespace_is = |namespace: &ak::Utf16FlyString| {
        name.namespace()
            .is_some_and(|name_namespace| name_namespace.raw_identity() == namespace.raw_identity())
    };
    let is_html = namespace_is(&namespace::HTML);

    // 1. Let result be null.
    // 2. If registry is "default", then set registry to the result of looking up a custom element registry given
    //    document.
    // NB: The caller passes ElementRegistry::of_document() for "default".

    // 3. Let definition be the result of looking up a custom element definition given registry, namespace, localName,
    //    and is.
    // OPTIMIZATION: Autonomous custom element names must contain a hyphen, and customized built-in elements require `is`.
    let may_be_custom_element = is.is_some() || units_contain_ascii(name.local_name().units(), b'-');
    let definition = match may_be_custom_element && is_html {
        true => look_up_a_custom_element_definition(registry.registry(document), name, is),
        false => None,
    };

    if let Some(definition) = definition {
        // 4. If definition is non-null, and definition's name is not equal to its local name (i.e., definition
        //    represents a customized built-in element):
        if !definition.name_equals_local_name() {
            // 1. Let interface be the element interface for localName and the HTML namespace.
            let interface = html_element_interface(name.local_name());

            // 2. Set result to the result of creating an element internal given document, interface, localName, the HTML
            //    namespace, prefix, "undefined", is, and registry.
            // NB: Only the HTML namespace has definitions, so the namespace of name is the HTML namespace.
            let result = create_an_element_internal(
                main_thread,
                document,
                interface,
                name,
                CUSTOM_ELEMENT_STATE_UNDEFINED,
                is,
                registry,
            );

            // 3. If synchronousCustomElements is true, then run this step while catching any exceptions:
            if synchronous_custom_elements {
                // 1. Upgrade result using definition.
                // If this step threw an exception exception:
                // 1. Report exception for definition's constructor's corresponding JavaScript object's associated
                //    realm's global object.
                // SAFETY: The element and the definition are live.
                if unsafe { web_html_upgrade_an_element_and_report(result.cell(), definition) } {
                    // 2. Set result's custom element state to "failed".
                    // SAFETY: The element is live.
                    unsafe { web_dom_element_set_custom_element_state_to_failed(NonNull::from(result.cell())) };
                }
            }
            // 4. Otherwise, enqueue a custom element upgrade reaction given result and definition.
            else {
                enqueue_a_custom_element_upgrade_reaction(result, definition);
            }
            return result;
        }

        // 5. Otherwise, if definition is non-null, then:
        // 1. If synchronousCustomElements is true:
        if synchronous_custom_elements {
            // 3. Run these steps while catching any exceptions:
            // If any of these steps threw an exception, then:
            // 1. Report exception for definition's constructor's corresponding JavaScript object's associated
            //    realm's global object.
            let prefix = name.prefix().map_or(0, |prefix| prefix.raw_identity());
            // SAFETY: The document, the strings, the registry and the definition are live.
            let constructed_element = unsafe {
                web_html_construct_autonomous_custom_element_and_report(
                    document.cell(),
                    name.local_name().raw_identity(),
                    prefix,
                    registry.registry(document).into(),
                    definition,
                )
            };
            return match constructed_element {
                // SAFETY: The bindings give a live element.
                Some(element) => unsafe { NodeRef::from_cell(element.as_ref(), main_thread) },
                // 2. Set result to the result of creating an element internal given document, HTMLUnknownElement,
                //    localName, the HTML namespace, prefix, "failed", null, and registry.
                None => create_an_element_internal(
                    main_thread,
                    document,
                    NodeClassId::HTMLUnknownElement,
                    name,
                    CUSTOM_ELEMENT_STATE_FAILED,
                    None,
                    registry,
                ),
            };
        }

        // 2. Otherwise:
        // 1. Set result to the result of creating an element internal given document, HTMLElement, localName, the HTML
        //    namespace, prefix, "undefined", null, and registry.
        let result = create_an_element_internal(
            main_thread,
            document,
            NodeClassId::HTMLElement,
            name,
            CUSTOM_ELEMENT_STATE_UNDEFINED,
            None,
            registry,
        );

        // 2. Enqueue a custom element upgrade reaction given result and definition.
        enqueue_a_custom_element_upgrade_reaction(result, definition);
        return result;
    }

    // 6. Otherwise:
    // 1. Let interface be the element interface for localName and namespace.
    let interface = if is_html {
        html_element_interface(name.local_name())
    } else if namespace_is(&namespace::SVG) {
        svg_element_interface(name.local_name())
    } else if namespace_is(&namespace::MATHML) {
        mathml_element_interface(name.local_name())
    } else {
        // https://dom.spec.whatwg.org/#concept-element-interface
        // The element interface for any name and namespace is Element, unless stated otherwise.
        NodeClassId::Element
    };

    // 2. Set result to the result of creating an element internal given document, interface, localName, namespace,
    //    prefix, "uncustomized", is, and registry.
    // 3. If namespace is the HTML namespace, and either localName is a valid custom element name or is is
    //    non-null, then set result's custom element state to "undefined".
    // NB: The element is made with the state that step 3 gives it, as nothing can see the one before.
    let state =
        match is_html && may_be_custom_element && (is.is_some() || is_valid_custom_element_name(name.local_name())) {
            true => CUSTOM_ELEMENT_STATE_UNDEFINED,
            false => CUSTOM_ELEMENT_STATE_UNCUSTOMIZED,
        };

    // 7. Return result.
    create_an_element_internal(main_thread, document, interface, name, state, is, registry)
}

/// The names of the elements that Rust creates through [`create_html_element`]: those that the methods of tables, table
/// sections and rows create, the option elements that an HTMLOptionsCollection appends, the br elements of a rendered
/// text fragment, the title elements, in the HTML namespace or the SVG one, that the title setter of a document creates,
/// and the br and li elements that editing algorithms create.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CreatedElementName {
    Caption,
    THead,
    TBody,
    TFoot,
    Tr,
    Td,
    Option,
    Br,
    Title,
    /// A title element in the SVG namespace.
    SvgTitle,
    Div,
    Slot,
    /// An svg element in the SVG namespace.
    Svg,
    /// A path element in the SVG namespace.
    SvgPath,
    Li,
    Span,
}

/// The result of creating an element given the node document `document`, and the local name and the namespace of `name`.
/// Runs no script, as no custom element definition has such a name.
/// https://dom.spec.whatwg.org/#concept-create-element
pub(crate) fn create_html_element(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    name: CreatedElementName,
) -> NodeRef {
    let (local_name, namespace) = match name {
        CreatedElementName::Caption => ("caption", &namespace::HTML),
        CreatedElementName::THead => ("thead", &namespace::HTML),
        CreatedElementName::TBody => ("tbody", &namespace::HTML),
        CreatedElementName::TFoot => ("tfoot", &namespace::HTML),
        CreatedElementName::Tr => ("tr", &namespace::HTML),
        CreatedElementName::Td => ("td", &namespace::HTML),
        CreatedElementName::Option => ("option", &namespace::HTML),
        CreatedElementName::Br => ("br", &namespace::HTML),
        CreatedElementName::Title => ("title", &namespace::HTML),
        CreatedElementName::SvgTitle => ("title", &namespace::SVG),
        CreatedElementName::Div => ("div", &namespace::HTML),
        CreatedElementName::Slot => ("slot", &namespace::HTML),
        CreatedElementName::Svg => ("svg", &namespace::SVG),
        CreatedElementName::SvgPath => ("path", &namespace::SVG),
        CreatedElementName::Li => ("li", &namespace::HTML),
        CreatedElementName::Span => ("span", &namespace::HTML),
    };
    with_qualified_name(
        main_thread,
        &ak::Utf16FlyString::from_utf8(local_name),
        None,
        Some(namespace),
        |main_thread, name| {
            create_an_element(
                main_thread,
                document,
                name,
                None,
                false,
                ElementRegistry::of_document(document),
            )
        },
    )
}

/// The result of creating an element given `document`, `local_name` and the HTML namespace.
/// https://dom.spec.whatwg.org/#concept-create-element
///
/// The editing algorithms only create elements whose names are those of HTML elements, which no custom element definition
/// has, so this runs no script.
pub(crate) fn create_element_in_html_namespace(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    local_name: &ak::Utf16FlyString,
) -> NodeRef {
    with_qualified_name(
        main_thread,
        local_name,
        None,
        Some(&namespace::HTML),
        |main_thread, name| {
            create_an_element(
                main_thread,
                document,
                name,
                None,
                false,
                ElementRegistry::of_document(document),
            )
        },
    )
}

/// Creates an element given `document`, the local name, namespace and prefix of `name`, the is value whose raw word is
/// `is`, 0 for null, `synchronous_custom_elements`, and `registry`, or "default" where `registry_is_default`, for
/// DOM::create_element().
///
/// # Safety
///
/// `document` must be a live document, `name` live parts of a qualified name that live for the call, `is` 0 or the raw
/// word of a live interned string, `registry` null or live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_create_an_element(
    document: &NodeCell,
    name: &QualifiedNameImpl,
    is: usize,
    synchronous_custom_elements: bool,
    registry_is_default: bool,
    registry: RawCustomElementRegistry,
) -> NonNull<NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    // SAFETY: Guaranteed by the caller.
    let is = (is != 0).then(|| unsafe { ak::Utf16FlyString::from_raw_borrowed(is) });
    let registry = match registry_is_default {
        true => ElementRegistry::of_document(document),
        // SAFETY: Guaranteed by the caller.
        false => ElementRegistry::new(document, unsafe { registry.get() }),
    };
    let element = create_an_element(
        &mut main_thread,
        document,
        name,
        is.as_ref(),
        synchronous_custom_elements,
        registry,
    );
    NonNull::from(element.cell())
}
