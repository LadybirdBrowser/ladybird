/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The HTML fragment serialization algorithm.
//! https://html.spec.whatwg.org/multipage/parsing.html#html-fragment-serialisation-algorithm

use ak::Utf16StringUnits;

use super::attributes::synchronize_attribute;
use super::attributes::{HTML_NAMESPACE, SVG_NAMESPACE};
use super::hooks;
use super::node_class::NodeClassId;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use super::node_ref::RawNodeRef;
use super::qualified_name::XML_NAMESPACE;
use super::qualified_name::XMLNS_NAMESPACE;
use super::slots::SHADOW_ROOT_CLONABLE;
use super::slots::SHADOW_ROOT_DELEGATES_FOCUS;
use super::slots::SHADOW_ROOT_SERIALIZABLE;
use super::strings::{push_units, units_equal_ascii};
use crate::html::custom_element_registry::CustomElementRegistry;
use crate::html::custom_element_registry::is_a_global_custom_element_registry;
use crate::html::custom_element_registry::is_value;
use crate::html::custom_element_registry::look_up_a_custom_element_registry;
use crate::html::template::template_contents;
use crate::stage::MainThread;

const MATHML_NAMESPACE: &str = "http://www.w3.org/1998/Math/MathML";
const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";

/// Appends the ASCII string `ascii` to `markup`.
#[inline(always)]
fn append_ascii(markup: &mut Vec<u16>, ascii: &str) {
    markup.extend(ascii.bytes().map(u16::from));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AttributeMode {
    No,
    Yes,
}

/// The steps that decide shouldAppendRegistryAttribute for `shadow`.
/// https://html.spec.whatwg.org/multipage/parsing.html#html-fragment-serialisation-algorithm
fn should_append_registry_attribute(shadow: NodeRef) -> bool {
    // 1. Let documentRegistry be shadow's node document's custom element registry.
    let document_registry = CustomElementRegistry::of_document(shadow.document());

    // 2. Let shadowRegistry be shadow's custom element registry.
    let shadow_registry = look_up_a_custom_element_registry(shadow);

    // 3. If documentRegistry is null and shadowRegistry is null, then return false.
    if document_registry.is_none() && shadow_registry.is_none() {
        return false;
    }

    // 4. If documentRegistry is a global custom element registry and shadowRegistry is a global custom
    //    element registry, then return false.
    if is_a_global_custom_element_registry(document_registry) && is_a_global_custom_element_registry(shadow_registry) {
        return false;
    }

    // 5. Return true.
    true
}

/// https://html.spec.whatwg.org/multipage/parsing.html#escapingString
fn append_escaped(markup: &mut Vec<u16>, units: Utf16StringUnits<'_>, attribute_mode: AttributeMode) {
    let mut append_unit = |unit: u16| match unit {
        // 1. Replace any occurrence of the "&" character by the string "&amp;".
        0x26 => append_ascii(markup, "&amp;"),
        // 2. Replace any occurrences of the U+00A0 NO-BREAK SPACE character by the string "&nbsp;".
        0xA0 => append_ascii(markup, "&nbsp;"),
        // 3. Replace any occurrences of the "<" character by the string "&lt;".
        0x3C => append_ascii(markup, "&lt;"),
        // 4. Replace any occurrences of the ">" character by the string "&gt;".
        0x3E => append_ascii(markup, "&gt;"),
        // 5. If the algorithm was invoked in the attribute mode, then replace any occurrences of the """ character by
        //    the string "&quot;".
        0x22 if attribute_mode == AttributeMode::Yes => append_ascii(markup, "&quot;"),
        _ => markup.push(unit),
    };
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            units.iter().for_each(|&unit| append_unit(u16::from(unit)));
        }
        Utf16StringUnits::Utf16(units) => units.iter().for_each(|&unit| append_unit(unit)),
    }
}

fn namespace_is(namespace: Option<Utf16StringUnits<'_>>, ascii: &str) -> bool {
    namespace.is_some_and(|namespace| units_equal_ascii(namespace, ascii))
}

/// https://html.spec.whatwg.org/multipage/parsing.html#serializes-as-void
pub(crate) fn serializes_as_void(element: NodeRef) -> bool {
    let name = element
        .element_core()
        .expect("the node is an element")
        .qualified_name()
        .parts();
    if !namespace_is(name.namespace().map(|namespace| namespace.units()), HTML_NAMESPACE) {
        return false;
    }
    [
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr",
        "basefont", "bgsound", "frame", "keygen",
    ]
    .iter()
    .any(|void_name| units_equal_ascii(name.local_name().units(), void_name))
}

/// What is left to serialize, once what was added after it is serialized. The algorithm recurses into itself for each
/// element, and script can nest elements deeper than the stack has room for, so this takes the place of the recursion.
enum Remaining {
    /// A child node of the node, and the siblings that follow it.
    Children(NodeRef),
    /// The end tag of an element with this tagname.
    EndTag(ak::Utf16FlyString),
    /// The end tag of the template element that stands for a shadow root.
    ShadowRootEndTag,
}

/// The state of the HTML fragment serialization algorithm.
struct Serializer<'a, 'm> {
    main_thread: &'a mut MainThread<'m>,
    /// serializableShadowRoots.
    serializable_shadow_roots: bool,
    /// shadowRoots.
    shadow_roots: &'a [RawNodeRef],
    /// s, the markup produced so far.
    markup: &'a mut Vec<u16>,
    remaining: Vec<Remaining>,
}

impl Serializer<'_, '_> {
    /// Serializes what remains.
    fn finish(&mut self) {
        while let Some(remaining) = self.remaining.pop() {
            match remaining {
                // 5. For each child node of the node, in tree order, run the following steps:
                Remaining::Children(current_node) => {
                    // 1. Let current node be the child node being processed.
                    if let Some(next) = current_node.next_sibling() {
                        self.remaining.push(Remaining::Children(next));
                    }
                    // 2. Append the appropriate string from the following list to s:
                    self.serialize_child(current_node);
                }
                Remaining::EndTag(tag_name) => {
                    append_ascii(self.markup, "</");
                    push_units(self.markup, tag_name.as_units());
                    append_ascii(self.markup, ">");
                }
                // 11. Append "</template>".
                Remaining::ShadowRootEndTag => append_ascii(self.markup, "</template>"),
            }
        }
    }

    fn serialize_element(&mut self, element: NodeRef) {
        let core = element.element_core().expect("the node is an element");
        let name = core.qualified_name().parts();

        // If current node is an element in the HTML namespace, the MathML namespace, or the SVG namespace, then let
        // tagname be current node's local name. Otherwise, let tagname be current node's qualified name.
        let namespace = name.namespace().map(|namespace| namespace.units());
        let tag_name = if namespace_is(namespace, HTML_NAMESPACE)
            || namespace_is(namespace, MATHML_NAMESPACE)
            || namespace_is(namespace, SVG_NAMESPACE)
        {
            name.local_name().to_fly_string()
        } else {
            name.as_string().to_fly_string()
        };

        // Append a U+003C LESS-THAN SIGN character (<), followed by tagname.
        append_ascii(self.markup, "<");
        push_units(self.markup, tag_name.as_units());

        // If current node's is value is not null, and the element does not have an is attribute in its attribute list,
        // then append the string " is="", followed by current node's is value escaped as described below in attribute
        // mode, followed by a U+0022 QUOTATION MARK character (").
        let has_is_attribute = core.attributes().iter().any(|attribute| {
            let name = attribute.name().parts();
            name.prefix().is_none() && name.local_name().raw_identity() == ak::fly_string_raw!("is")
        });
        if !has_is_attribute && let Some(is_value) = is_value(element) {
            append_ascii(self.markup, " is=\"");
            append_escaped(self.markup, is_value.as_units(), AttributeMode::Yes);
            append_ascii(self.markup, "\"");
        }

        // For each attribute that the element has, append a U+0020 SPACE character, the attribute's serialized name as
        // described below, a U+003D EQUALS SIGN character (=), a U+0022 QUOTATION MARK character ("), the attribute's
        // value, escaped as described below in attribute mode, and a second U+0022 QUOTATION MARK character (").
        // NB: The element's inline style is written to its style attribute first, which adds the attribute if the
        //     element has none yet.
        synchronize_attribute(self.main_thread, element, || true);
        let core = element.element_core().expect("the node is an element");
        for attribute in core.attributes() {
            let name = attribute.name().parts();
            let attribute_namespace = name.namespace().map(|namespace| namespace.units());
            let local_name = name.local_name().to_fly_string();

            append_ascii(self.markup, " ");

            // An attribute's serialized name for the purposes of the previous paragraph must be determined as follows:
            // -> If the attribute has no namespace:
            if attribute_namespace.is_none() {
                // The attribute's serialized name is the attribute's local name.
                push_units(self.markup, local_name.as_units());
            }
            // -> If the attribute is in the XML namespace:
            else if namespace_is(attribute_namespace, XML_NAMESPACE) {
                // The attribute's serialized name is the string "xml:" followed by the attribute's local name.
                append_ascii(self.markup, "xml:");
                push_units(self.markup, local_name.as_units());
            }
            // -> If the attribute is in the XMLNS namespace and the attribute's local name is xmlns:
            else if namespace_is(attribute_namespace, XMLNS_NAMESPACE)
                && local_name.raw_identity() == ak::fly_string_raw!("xmlns")
            {
                // The attribute's serialized name is the string "xmlns".
                append_ascii(self.markup, "xmlns");
            }
            // -> If the attribute is in the XMLNS namespace and the attribute's local name is not xmlns:
            else if namespace_is(attribute_namespace, XMLNS_NAMESPACE) {
                // The attribute's serialized name is the string "xmlns:" followed by the attribute's local name.
                append_ascii(self.markup, "xmlns:");
                push_units(self.markup, local_name.as_units());
            }
            // -> If the attribute is in the XLink namespace:
            else if namespace_is(attribute_namespace, XLINK_NAMESPACE) {
                // The attribute's serialized name is the string "xlink:" followed by the attribute's local name.
                append_ascii(self.markup, "xlink:");
                push_units(self.markup, local_name.as_units());
            }
            // -> If the attribute is in some other namespace:
            else {
                // The attribute's serialized name is the attribute's qualified name.
                push_units(self.markup, name.as_string().units());
            }

            append_ascii(self.markup, "=\"");
            append_escaped(self.markup, attribute.value().units(), AttributeMode::Yes);
            append_ascii(self.markup, "\"");
        }

        // Append a U+003E GREATER-THAN SIGN character (>).
        append_ascii(self.markup, ">");

        // If current node serializes as void, then continue on to the next child node at this point.
        if serializes_as_void(element) {
            return;
        }

        // Append the value of running the HTML fragment serialization algorithm with current node,
        // serializableShadowRoots, and shadowRoots (thus recursing into this algorithm for that node), followed by a
        // U+003C LESS-THAN SIGN character (<), a U+002F SOLIDUS character (/), tagname again, and finally a U+003E
        // GREATER-THAN SIGN character (>).
        self.remaining.push(Remaining::EndTag(tag_name));
        self.serialize_fragment(element);
    }

    /// Leaves the child nodes of `node`, and those of its shadow root, to finish().
    /// https://html.spec.whatwg.org/multipage/parsing.html#html-fragment-serialisation-algorithm
    fn serialize_fragment(&mut self, node: NodeRef) {
        // The algorithm takes as input a DOM Element, Document, or DocumentFragment referred to as the node.
        debug_assert!(matches!(
            node.node_type(),
            NodeType::ELEMENT_NODE | NodeType::DOCUMENT_NODE | NodeType::DOCUMENT_FRAGMENT_NODE
        ));
        let mut actual_node = node;

        if node.is_element() {
            // 1. If the node serializes as void, then return the empty string.
            if serializes_as_void(node) {
                return;
            }

            // 2. Let s be a string, and initialize it to the empty string.
            // NB: s is the markup that the caller passed in.

            // 3. If the node is a template element, then let the node instead be the template element's template
            //    contents (a DocumentFragment node).
            if node.class_id().is_a(NodeClassId::HTMLTemplateElement) {
                actual_node = template_contents(node);
            }
        }

        // NB: Step 5 runs in finish(), after the shadow root is serialized.
        if let Some(child) = actual_node.first_child() {
            self.remaining.push(Remaining::Children(child));
        }

        if node.is_element() {
            // 4. If current node is a shadow host, then:
            // 1. Let shadow be current node's shadow root.
            if let Some(shadow) = node.shadow_root() {
                self.serialize_shadow_root(shadow);
            }
        }

        // 6. Return s.
    }

    fn serialize_shadow_root(&mut self, shadow: NodeRef) {
        let flags = shadow
            .shadow_root_core()
            .expect("a shadow root has a shadow root core")
            .flags();
        let serializable = flags & SHADOW_ROOT_SERIALIZABLE != 0;

        // 2. If one of the following is true:
        //    - serializableShadowRoots is true and shadow's serializable is true; or
        //    - shadowRoots contains shadow,
        if !(self.serializable_shadow_roots && serializable) && !self.shadow_roots.contains(&shadow) {
            return;
        }

        // then:
        // 1. Append "<template shadowrootmode="".
        append_ascii(self.markup, "<template shadowrootmode=\"");

        // 2. If shadow's mode is "open", then append "open". Otherwise, append "closed".
        append_ascii(
            self.markup,
            if shadow.is_closed_shadow_root() {
                "closed"
            } else {
                "open"
            },
        );

        // 3. Append """.
        append_ascii(self.markup, "\"");

        // 4. If shadow's delegates focus is set, then append " shadowrootdelegatesfocus=""".
        if flags & SHADOW_ROOT_DELEGATES_FOCUS != 0 {
            append_ascii(self.markup, " shadowrootdelegatesfocus=\"\"");
        }

        // 5. If shadow's serializable is set, then append " shadowrootserializable=""".
        if serializable {
            append_ascii(self.markup, " shadowrootserializable=\"\"");
        }

        // 6. If shadow's slot assignment is "manual", then append " shadowrootslotassignment="manual"".
        if shadow
            .shadow_root_core()
            .expect("a shadow root has a shadow root core")
            .is_manual()
        {
            append_ascii(self.markup, " shadowrootslotassignment=\"manual\"");
        }

        // 7. If shadow's clonable is set, then append " shadowrootclonable=""".
        if flags & SHADOW_ROOT_CLONABLE != 0 {
            append_ascii(self.markup, " shadowrootclonable=\"\"");
        }

        // 7. Let shouldAppendRegistryAttribute be the result of running these steps:
        // 8. If shouldAppendRegistryAttribute is true, then append " shadowrootcustomelementregistry=""".
        if should_append_registry_attribute(shadow) {
            append_ascii(self.markup, " shadowrootcustomelementregistry=\"\"");
        }

        // 9. Append ">".
        append_ascii(self.markup, ">");

        // 10. Append the value of running the HTML fragment serialization algorithm with shadow,
        //    serializableShadowRoots, and shadowRoots (thus recursing into this algorithm for that element).
        self.remaining.push(Remaining::ShadowRootEndTag);
        self.serialize_fragment(shadow);
    }

    fn serialize_child(&mut self, current_node: NodeRef) {
        match current_node.node_type() {
            // -> If current node is an Element
            NodeType::ELEMENT_NODE => self.serialize_element(current_node),
            // -> If current node is a Text node
            NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE => {
                // If the parent of current node is a style, script, xmp, iframe, noembed, noframes, or plaintext
                // element, or if the parent of current node is a noscript element and scripting is enabled for the
                // node, then append the value of current node's data IDL attribute literally.
                // Otherwise, append the value of current node's data IDL attribute, escaped as described below.
                let literally = current_node
                    .parent()
                    .is_some_and(|parent| self.text_in_parent_is_literal(parent));
                let data = current_node.read(self.main_thread).data().units();
                if literally {
                    push_units(self.markup, data);
                } else {
                    append_escaped(self.markup, data, AttributeMode::No);
                }
            }
            // -> If current node is a Comment
            NodeType::COMMENT_NODE => {
                // Append the literal string "<!--" (U+003C LESS-THAN SIGN, U+0021 EXCLAMATION MARK, U+002D
                // HYPHEN-MINUS, U+002D HYPHEN-MINUS), followed by the value of current node's data IDL attribute,
                // followed by the literal string "-->" (U+002D HYPHEN-MINUS, U+002D HYPHEN-MINUS, U+003E GREATER-THAN
                // SIGN).
                append_ascii(self.markup, "<!--");
                push_units(self.markup, current_node.read(self.main_thread).data().units());
                append_ascii(self.markup, "-->");
            }
            // -> If current node is a ProcessingInstruction
            NodeType::PROCESSING_INSTRUCTION_NODE => {
                // Append "<?", followed by the value of current node's target, U+0020 SPACE, the value of current
                // node's data, and "?>".
                // FIXME: Use "?>" as the processing instruction terminator.
                append_ascii(self.markup, "<?");
                let target = current_node
                    .processing_instruction_core()
                    .expect("the node is a processing instruction")
                    .target()
                    .units();
                push_units(self.markup, target);
                append_ascii(self.markup, " ");
                push_units(self.markup, current_node.read(self.main_thread).data().units());
                append_ascii(self.markup, ">");
            }
            // -> If current node is a DocumentType
            NodeType::DOCUMENT_TYPE_NODE => {
                // Append the literal string "<!DOCTYPE" (U+003C LESS-THAN SIGN, U+0021 EXCLAMATION MARK, U+0044 LATIN
                // CAPITAL LETTER D, U+004F LATIN CAPITAL LETTER O, U+0043 LATIN CAPITAL LETTER C, U+0054 LATIN CAPITAL
                // LETTER T, U+0059 LATIN CAPITAL LETTER Y, U+0050 LATIN CAPITAL LETTER P, U+0045 LATIN CAPITAL LETTER
                // E), followed by a space (U+0020 SPACE), followed by the value of current node's name IDL attribute,
                // followed by the literal string ">" (U+003E GREATER-THAN SIGN).
                append_ascii(self.markup, "<!DOCTYPE ");
                push_units(
                    self.markup,
                    current_node
                        .document_type_core()
                        .expect("the node is a doctype")
                        .name()
                        .units(),
                );
                append_ascii(self.markup, ">");
            }
            _ => {}
        }
    }

    /// Whether the data of a Text node whose parent is `parent` is appended literally.
    fn text_in_parent_is_literal(&mut self, parent: NodeRef) -> bool {
        if !parent.class_id().is_a(NodeClassId::HTMLElement) {
            return false;
        }
        let local_name = parent
            .element_core()
            .expect("an HTML element is an element")
            .qualified_name()
            .parts()
            .local_name()
            .raw_identity();
        match local_name {
            ak::fly_string_raw!("style")
            | ak::fly_string_raw!("script")
            | ak::fly_string_raw!("xmp")
            | ak::fly_string_raw!("iframe")
            | ak::fly_string_raw!("noembed")
            | ak::fly_string_raw!("noframes")
            | ak::fly_string_raw!("plaintext") => true,
            ak::fly_string_raw!("noscript") => !hooks::scripting_is_disabled(self.main_thread, parent),
            _ => false,
        }
    }
}

/// The HTML fragment serialization of `node`, given false and no shadow roots, as the fragment serializing algorithm
/// steps take it for a node of an HTML document.
/// https://html.spec.whatwg.org/multipage/parsing.html#html-fragment-serialisation-algorithm
pub(crate) fn html_fragment_serialization(main_thread: &mut MainThread<'_>, node: NodeRef) -> Vec<u16> {
    let mut markup = Vec::new();
    let mut serializer = Serializer {
        main_thread,
        serializable_shadow_roots: false,
        shadow_roots: &[],
        markup: &mut markup,
        remaining: Vec::new(),
    };
    serializer.serialize_fragment(node);
    serializer.finish();
    markup
}

/// The HTML fragment serialization of `node` given `serializable_shadow_roots` and `shadow_roots`, or with `outer`, the
/// serialization of the element `node` itself, which outerHTML returns.
/// https://html.spec.whatwg.org/multipage/parsing.html#html-fragment-serialisation-algorithm
pub(crate) fn html_fragment_serialization_given(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    serializable_shadow_roots: bool,
    shadow_roots: &[RawNodeRef],
    outer: bool,
) -> ak::Utf16String {
    let mut markup = Vec::new();
    let mut serializer = Serializer {
        main_thread,
        serializable_shadow_roots,
        shadow_roots,
        markup: &mut markup,
        remaining: Vec::new(),
    };
    // NB: Element.outerHTML serializes the element itself, not just its children.
    if outer {
        serializer.serialize_element(node);
    } else {
        serializer.serialize_fragment(node);
    }
    serializer.finish();
    ak::Utf16String::from_utf16(&markup)
}
