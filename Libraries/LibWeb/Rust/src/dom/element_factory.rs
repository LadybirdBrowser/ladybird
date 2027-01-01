/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2020-2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Creating an element, https://dom.spec.whatwg.org/#concept-create-element.

use crate::dom::entry_node::EntryNode;
use core::ptr::NonNull;

use super::attributes::{append_copies_of_attributes, release_qualified_name, synchronize_attribute};
use super::element::CustomElementState;
use super::element::set_custom_element_state;
use super::element_core::ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY;
use super::element_interface::html_element_interface;
use super::element_interface::mathml_element_interface;
use super::element_interface::svg_element_interface;
use super::element_objects::ElementConstructor;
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
use super::strings::FlyStringField;
use super::strings::units_contain_ascii;
use crate::html::custom_element_reactions::enqueue_a_custom_element_upgrade_reaction;
use crate::html::custom_element_registry::RawCustomElementRegistry;
use crate::html::custom_element_registry::hooks;
use crate::html::custom_element_registry::look_up_a_custom_element_definition;
use crate::html::custom_element_registry::look_up_a_custom_element_registry;
use crate::html::custom_element_registry::set_custom_element_registry;
use crate::html::custom_element_registry::set_is_value;
use crate::html::custom_element_registry::{CustomElementRegistry, is_value};
use crate::namespace;
use crate::stage::MainThread;
use crate::stage::MainThreadToken;
use crate::stage::MayRunScript;
use crate::stage::OnMainThread;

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
        // NB: This is the test of set_custom_element_registry().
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
#[inline]
pub(crate) fn with_qualified_name<'host, T: MainThreadToken<'host>, R>(
    main_thread: &mut T,
    local_name: &ak::Utf16FlyString,
    prefix: Option<&ak::Utf16FlyString>,
    namespace: Option<&ak::Utf16FlyString>,
    steps: impl FnOnce(&mut T, &QualifiedNameImpl) -> R,
) -> R {
    let raw = |string: Option<&ak::Utf16FlyString>| string.map_or(0, ak::Utf16FlyString::raw_identity);
    // SAFETY: The strings are live for the call.
    let name = unsafe {
        qualified_name::ensure(
            main_thread.main_thread(),
            local_name.raw_identity(),
            raw(prefix),
            raw(namespace),
        )
    };
    // SAFETY: The reference taken above keeps the parts alive.
    let result = steps(main_thread, unsafe { name.as_ref() });
    release_qualified_name(main_thread.main_thread(), name);
    result
}

/// https://dom.spec.whatwg.org/#create-an-element-internal
#[inline]
fn create_an_element_internal(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    interface: ElementConstructor<'_>,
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
        set_custom_element_registry(main_thread, element, Some(registry));
    }
    if is.is_some() {
        set_is_value(main_thread, element, is);
    }

    // 2. Assert: element's attribute list is empty.
    // NB: A new element has no attributes.

    // 3. Return element.
    element
}

/// Creates an element as [`create_an_element`] does when no custom element definition applies, its state is
/// "uncustomized" and there is no is value. `interface` is the element interface for the name and namespace.
pub(crate) fn create_an_uncustomized_element(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    interface: ElementConstructor<'_>,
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
    main_thread: &mut MayRunScript<'_>,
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
                interface.into(),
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
                if (hooks().upgrade_an_element_and_report.get(main_thread))(result.cell(), definition) {
                    // 2. Set result's custom element state to "failed".
                    set_custom_element_state(main_thread, result, CustomElementState::Failed);
                }
            }
            // 4. Otherwise, enqueue a custom element upgrade reaction given result and definition.
            else {
                enqueue_a_custom_element_upgrade_reaction(main_thread, result, definition);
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
            let constructed_element = (hooks().construct_autonomous_custom_element_and_report)(
                document.cell(),
                &name.local_name().to_fly_string(),
                name.prefix().map(FlyStringField::to_fly_string).as_ref(),
                registry.registry(document),
                definition,
            );
            // 2. Set result to the result of creating an element internal given document, HTMLUnknownElement,
            //    localName, the HTML namespace, prefix, "failed", null, and registry.
            return constructed_element.unwrap_or_else(|| {
                create_an_element_internal(
                    main_thread,
                    document,
                    NodeClassId::HTMLUnknownElement.into(),
                    name,
                    CUSTOM_ELEMENT_STATE_FAILED,
                    None,
                    registry,
                )
            });
        }

        // 2. Otherwise:
        // 1. Set result to the result of creating an element internal given document, HTMLElement, localName, the HTML
        //    namespace, prefix, "undefined", null, and registry.
        let result = create_an_element_internal(
            main_thread,
            document,
            NodeClassId::HTMLElement.into(),
            name,
            CUSTOM_ELEMENT_STATE_UNDEFINED,
            None,
            registry,
        );

        // 2. Enqueue a custom element upgrade reaction given result and definition.
        enqueue_a_custom_element_upgrade_reaction(main_thread, result, definition);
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
    create_an_element_internal(main_thread, document, interface.into(), name, state, is, registry)
}

/// The names of the elements that Rust creates through [`create_html_element`]: those that the methods of tables, table
/// sections and rows create, the option elements that an HTMLOptionsCollection appends, the br elements of a rendered
/// text fragment, the title elements, in the HTML namespace or the SVG one, that the title setter of a document creates,
/// the br and li elements that editing algorithms create, and the elements of the internal shadow trees of form controls,
/// and of details, marquee, meter and progress elements.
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
    SvgRect,
    SvgDefs,
    SvgClipPath,
    Li,
    Span,
    Button,
    Label,
    Style,
    Summary,
}

/// The result of creating an element given the node document `document`, and the local name and the namespace of `name`.
/// Runs no script, as no custom element definition has such a name.
/// https://dom.spec.whatwg.org/#concept-create-element
pub(crate) fn create_html_element(
    main_thread: &mut MayRunScript<'_>,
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
        CreatedElementName::SvgRect => ("rect", &namespace::SVG),
        CreatedElementName::SvgDefs => ("defs", &namespace::SVG),
        CreatedElementName::SvgClipPath => ("clipPath", &namespace::SVG),
        CreatedElementName::Li => ("li", &namespace::HTML),
        CreatedElementName::Span => ("span", &namespace::HTML),
        CreatedElementName::Button => ("button", &namespace::HTML),
        CreatedElementName::Label => ("label", &namespace::HTML),
        CreatedElementName::Style => ("style", &namespace::HTML),
        CreatedElementName::Summary => ("summary", &namespace::HTML),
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

/// The result of creating an element given `document`, "body" and the HTML namespace, with the custom element registry
/// looked up given `registry_node`, if there is one, rather than the default one. Runs no script, as no custom element
/// definition has that name.
/// https://dom.spec.whatwg.org/#concept-create-element
pub(crate) fn create_body_element(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    registry_node: Option<NodeRef>,
) -> NodeRef {
    let registry = match registry_node {
        Some(node) => ElementRegistry::look_up(document, node),
        None => ElementRegistry::of_document(document),
    };
    with_qualified_name(
        main_thread,
        &ak::Utf16FlyString::from_utf8("body"),
        None,
        Some(&namespace::HTML),
        |main_thread, name| create_an_element(main_thread, document, name, None, false, registry),
    )
}

/// The result of creating an element given `document`, `local_name` and the HTML namespace.
/// https://dom.spec.whatwg.org/#concept-create-element
///
/// The callers only create elements whose names are those of HTML elements, which no custom element definition has, so
/// this runs no script.
pub(crate) fn create_element_in_html_namespace(
    main_thread: &mut MayRunScript<'_>,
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

/// An element named `local_name` that is like `element` otherwise: it has the node document, namespace, namespace prefix,
/// is value and attributes of `element`, but no children.
pub fn element_like_with_local_name(
    cx: impl OnMainThread,
    element: &NodeCell,
    local_name: &ak::Utf16FlyString,
) -> NodeRef {
    let (mut main_thread, element) = super::bindings::may_run_script_and_node(cx, element);
    synchronize_attribute(&mut main_thread, element, || true);
    let core = element.element_core().expect("only an element has attributes");
    let name = core.qualified_name().parts();
    let prefix = name.prefix().map(|prefix| prefix.to_fly_string());
    let namespace = name.namespace().map(|namespace| namespace.to_fly_string());
    let is = is_value(element);
    let document = element.document();
    let new_element = with_qualified_name(
        &mut main_thread,
        local_name,
        prefix.as_ref(),
        namespace.as_ref(),
        |main_thread, name| {
            let registry = ElementRegistry::of_document(document);
            create_an_element(main_thread, document, name, is.as_ref(), false, registry)
        },
    );
    append_copies_of_attributes(&mut main_thread, core, new_element, 0);
    new_element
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
    document: EntryNode<'_>,
    name: &QualifiedNameImpl,
    is: usize,
    synchronous_custom_elements: bool,
    registry_is_default: bool,
    registry: RawCustomElementRegistry,
) -> NonNull<NodeCell> {
    let (mut main_thread, document) = document.enter_to_run_script();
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
