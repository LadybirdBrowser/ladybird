/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The accessible name and description computation.
//! https://www.w3.org/TR/accname-1.2/#mapping_additional_nd_te

use std::collections::HashSet;

use ak::{Utf16FlyString, Utf16StringUnits};

use crate::css::css_enums::{content_visibility, visibility};
use crate::dom::collection::for_each_label;
use crate::dom::cssom_view::{document_and_host, forced_read, layout_node};
use crate::dom::document::{UpdateLayoutReason, update_layout_if_needed_for_node};
use crate::dom::element::as_element;
use crate::dom::element_core::INPUT_TYPE_STATE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_IMAGE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_PASSWORD;
use crate::dom::element_core::INPUT_TYPE_STATE_RESET_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_SUBMIT_BUTTON;
use crate::dom::element_visibility::{
    is_in_content_visibility_hidden_skipped_contents, skips_contents_for_content_visibility_hidden,
};
use crate::dom::language::parent_or_shadow_host_element;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodePointer;
use crate::dom::node_directory::unique_id;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::descendant_text_content;
use crate::dom::rooted_nodes::RootedNodes;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::dom::slots;
use crate::dom::strings::{push_units, units_equal_ascii};
use crate::editing::algorithms::is_text;
use crate::html::accessibility_tree::password_mask_offset;
use crate::html::aria_attributes::{append_elements_referred_to, value_or_default_semantics};
use crate::html::aria_role::{AriaRole, NameCheck, RoleLookup, look_up_role};
use crate::html::attr_associated::{ReflectedElementsAttribute, ReflectedTarget, with_explicitly_set_attr_elements};
use crate::html::input_state::{self, type_state};
use crate::html::label::is_labelable;
use crate::html::microsyntaxes::code_units;
use crate::html::option;
use crate::html::presentational_hints::attribute;
use crate::html::select;
use crate::html::text_control;
use crate::layout::counters::CounterOwner;
use crate::layout::node_data::{GENERATED_FOR_AFTER, GENERATED_FOR_BEFORE};
use crate::layout::script_entries::{generated_content_accessible_text, rendered_text_of_text_row};
use crate::painting::style_queries;
use crate::render_state::DocumentHost;
use crate::stage::MainThread;
use libwebcommon_rust::infra::character_types;
use libwebcommon_rust::infra::strings::{split_on_ascii_whitespace, strip_and_collapse_ascii_whitespace};

const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";

#[derive(Clone, Copy, PartialEq, Eq)]
enum IsDescendant {
    No,
    Yes,
}

fn append_string(text: &mut Vec<u16>, string: &ak::Utf16String) {
    push_units(text, string.as_units());
}

fn to_vec(string: &ak::Utf16String) -> Vec<u16> {
    let mut text = Vec::with_capacity(string.length_in_code_units());
    append_string(&mut text, string);
    text
}

fn is_ascii_whitespace(units: Utf16StringUnits<'_>) -> bool {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            units.iter().all(|&unit| character_types::is_ascii_whitespace(unit))
        }
        Utf16StringUnits::Utf16(units) => units.iter().all(|&unit| character_types::is_ascii_whitespace(unit)),
    }
}

/// https://www.w3.org/TR/wai-aria-1.2/#namefromcontent
fn allows_name_from_content(role: AriaRole) -> bool {
    use AriaRole as Role;
    matches!(
        role,
        Role::button
            | Role::cell
            | Role::checkbox
            | Role::columnheader
            | Role::gridcell
            | Role::heading
            | Role::link
            | Role::menuitem
            | Role::menuitemcheckbox
            | Role::menuitemradio
            | Role::option
            | Role::radio
            | Role::row
            | Role::rowheader
            | Role::sectionhead
            | Role::switch_
            | Role::tab
            | Role::tooltip
            | Role::treeitem
    )
}

fn is_password_input(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLInputElement) && type_state(node) == INPUT_TYPE_STATE_PASSWORD
}

/// The first child of `parent` of the class `class_id`.
fn first_child_of_class(parent: NodeRef, class_id: NodeClassId) -> Option<NodeRef> {
    parent.children().find(|child| child.class_id().is_a(class_id))
}

/// What a name and description depend on besides the inclusive ancestors and descendants of their element.
#[derive(Default)]
pub(crate) struct TextSources {
    /// The unique IDs of the controls whose labels they depend on.
    pub(crate) labeled_controls: Vec<i64>,
    /// The unique IDs of those labels.
    pub(crate) labels: Vec<i64>,
    /// The IDs that decide which elements they come from.
    pub(crate) ids: Vec<Utf16FlyString>,
    pub(crate) any_node: bool,
}

impl TextSources {
    /// Notes the elements that the aria-labelledby or aria-describedby of `element` refers to, or can come to refer to.
    fn note_references(
        &mut self,
        main_thread: &MainThread<'_>,
        element: NodeRef,
        reference: ReflectedElementsAttribute,
    ) {
        let ids = attribute(as_element(main_thread, element), reference.local_name().raw_identity());
        for id in ids.iter().flat_map(|ids| split_on_ascii_whitespace(ids.units())) {
            self.ids.push(Utf16FlyString::from_utf16(&code_units(id)));
        }
        // NB: The elements set through element reflection or ElementInternals can be anywhere.
        self.any_node |= [ReflectedTarget::Element, ReflectedTarget::ElementInternals]
            .into_iter()
            .any(|target| with_explicitly_set_attr_elements(element, target, reference, |_| ()).is_some());
    }
}

struct Computation<'a, 'b> {
    main_thread: &'a mut MainThread<'b>,
    sources: &'a mut TextSources,
    visited_nodes: HashSet<NodePointer>,
    role_lookup: RoleLookup,
    /// Whether the content of the element being named gives it no name.
    only_names_from_author: bool,
    /// Whether the current node is part of an aria-labelledby or aria-describedby traversal.
    is_in_reference_traversal: bool,
    /// Whether the current node is part of the traversal of a hidden element that aria-labelledby or aria-describedby
    /// refers to.
    is_in_hidden_traversal: bool,
}

impl Computation<'_, '_> {
    /// The value of the ARIA attribute of `element` whose name has the raw word `name`, or its default semantics for it.
    fn aria_value(&self, element: NodeRef, name: usize) -> Option<ak::Utf16String> {
        value_or_default_semantics(self.main_thread, element, name)
    }

    /// The layout of the document of `node`, once it is up to date for `node`.
    fn updated_layout(&mut self, node: NodeRef) -> Option<&'static DocumentHost> {
        update_layout_if_needed_for_node(self.main_thread, node, UpdateLayoutReason::NavigableSelectedText);
        document_and_host(self.main_thread, node.document())
    }

    /// The text of the generated content of the pseudo-element of kind `generated_for` on `element`.
    fn append_generated_content(&mut self, text: &mut Vec<u16>, element: NodeRef, generated_for: u8) {
        // NB: The generated content of a pseudo-element is only known once layout has built its box.
        let Some(host) = self.updated_layout(element) else {
            return;
        };
        if skips_contents_for_content_visibility_hidden(self.main_thread, element)
            || is_in_content_visibility_hidden_skipped_contents(self.main_thread, element)
        {
            return;
        }
        let Some(style_node) = element.read(self.main_thread).core().style_node_id() else {
            return;
        };
        if host
            .row_identities(forced_read())
            .bound_pseudo_element_row(style_node, generated_for)
            .is_none()
        {
            return;
        }
        if self.is_hidden_and_not_referenced(element) {
            return;
        }
        // NB: The build that registers this box also resolves its content — and it stays put until the box is
        //     rebuilt. So, a registered box in an up-to-date layout tree always has one.
        let owner = CounterOwner {
            element: style_node,
            generated_for,
        };
        text.extend_from_slice(&generated_content_accessible_text(host, owner));
    }

    /// Whether spaces set `child`, whose text alternative is `text`, apart from the text around it.
    fn is_set_apart(&mut self, child: NodeRef, text: &[u16]) -> bool {
        let host = self.updated_layout(child);
        let Some((host, slot)) = host.and_then(|host| Some((host, layout_node(self.main_thread, host, child)?))) else {
            return self.is_in_hidden_traversal || self.has_display_contents(child);
        };
        if !child.is_element() {
            return false;
        }
        let is_image = child.class_id().is_a(NodeClassId::HTMLImageElement);
        host.read_rows(forced_read(), false, |rows| {
            let display = style_queries::display(rows, slot);
            if !display.is_inline_outside() || !display.is_flow_inside() || style_queries::is_break(rows, slot) {
                return true;
            }
            // NB: The box of an image that shows its alternative text isn't a replaced one.
            (is_image || style_queries::is_replaced_box(rows, slot)) && !text.is_empty()
        })
    }

    fn has_display_contents(&self, node: NodeRef) -> bool {
        node.read(self.main_thread)
            .as_element()
            .and_then(|element| element.installed_style())
            .is_some_and(|style| style.computed_values().display().is_contents())
    }

    fn has_layout_node(&self, node: NodeRef) -> bool {
        document_and_host(self.main_thread, node.document())
            .is_some_and(|host| layout_node(self.main_thread, host, node).is_some())
    }

    fn is_hidden(&self, element: NodeRef) -> bool {
        let style = as_element(self.main_thread, element).installed_style();
        let values = style.as_ref().map(|style| style.computed_values());
        // https://drafts.csswg.org/css-display-3/#valdef-display-contents
        // The element itself does not generate any boxes, but its children and pseudo-elements still generate boxes and text sequences as normal.
        if !values.is_some_and(|values| values.display().is_contents()) && !self.has_layout_node(element) {
            return true;
        }
        if values.is_some_and(|values| values.visibility() != visibility::VISIBLE) {
            return true;
        }
        // NB: The walk below does not see the slot that an element is assigned to.
        if is_in_content_visibility_hidden_skipped_contents(self.main_thread, element) {
            return true;
        }
        let mut self_or_ancestor = Some(element);
        while let Some(node) = self_or_ancestor {
            self_or_ancestor = node.parent_or_shadow_host();
            let Some(element) = node.read(self.main_thread).as_element() else {
                continue;
            };
            // NB: A boxless display:contents element can also be inside an undisplayed subtree.
            if element.installed_style().is_some_and(|style| {
                let values = style.computed_values();
                values.display().is_none() || values.content_visibility() == content_visibility::HIDDEN
            }) {
                return true;
            }
            if attribute(element, ak::fly_string_raw!("aria-hidden"))
                .is_some_and(|hidden| units_equal_ascii(hidden.units(), "true"))
            {
                return true;
            }
        }
        false
    }

    /// Whether `element` is hidden, and isn't part of a reference whose root is hidden, for step 2A.
    fn is_hidden_and_not_referenced(&self, element: NodeRef) -> bool {
        !self.is_in_hidden_traversal && self.is_hidden(element)
    }

    /// The text alternative of `root`, which a reference leads to.
    fn text_alternative_of_traversal_root(&mut self, root: NodeRef) -> Vec<u16> {
        let was_in_hidden_traversal = self.is_in_hidden_traversal;
        self.updated_layout(root);
        self.is_in_hidden_traversal |= root.is_element() && self.is_hidden(root);
        let text = self.name_or_description(root, IsDescendant::Yes, None);
        self.is_in_hidden_traversal = was_in_hidden_traversal;
        text
    }

    /// The textual contents of the text node `text`, unless they are hidden and nothing refers to them.
    fn text_alternative(&mut self, text: NodeRef) -> Option<Vec<u16>> {
        if let Some(parent) = parent_or_shadow_host_element(text)
            && self.is_hidden_and_not_referenced(parent)
        {
            return None;
        }
        if let Some(input) = text
            .root()
            .parent_or_shadow_host()
            .filter(|host| is_password_input(*host))
            && text_control::text_node(&input) == Some(text)
        {
            return Some(self.password_mask(input));
        }
        if let Some(host) = document_and_host(self.main_thread, text.document())
            && let Some(slot) = layout_node(self.main_thread, host, text)
        {
            let rendered_text = rendered_text_of_text_row(host, slot);
            if !rendered_text.is_empty() {
                return Some(rendered_text);
            }
        }
        let mut data = Vec::new();
        self.append_data(&mut data, text);
        Some(data)
    }

    /// The aria-label of `element`, or its default semantics for it, where it is not undefined, not the empty string,
    /// nor ASCII whitespace alone.
    fn non_blank_aria_label(&mut self, element: NodeRef) -> Option<ak::Utf16String> {
        self.aria_value(element, ak::fly_string_raw!("aria-label"))
            .filter(|label| !label.is_empty() && !is_ascii_whitespace(label.as_units()))
    }

    fn attribute_value(&self, element: NodeRef, name: usize) -> Option<Vec<u16>> {
        let element = element.read(self.main_thread).as_element()?;
        attribute(element, name).map(|value| {
            let mut text = Vec::new();
            push_units(&mut text, value.units());
            text
        })
    }

    fn text_content(&self, node: NodeRef) -> ak::Utf16String {
        descendant_text_content(self.main_thread, node)
    }

    fn append_data(&self, text: &mut Vec<u16>, node: NodeRef) {
        push_units(text, node.read(self.main_thread).data().units());
    }

    /// The mask of the value of the password input `input`.
    fn password_mask(&mut self, input: NodeRef) -> Vec<u16> {
        let value = text_control::relevant_value(self.main_thread, input);
        let password = value.to_utf16();
        vec![0x2022; password_mask_offset(&password, password.len())]
    }

    /// The value of the input element `input`, or its mask for a password input.
    fn input_value(&mut self, input: NodeRef) -> Vec<u16> {
        if is_password_input(input) {
            self.password_mask(input)
        } else {
            to_vec(&input_state::value(self.main_thread, input))
        }
    }

    fn role(&mut self, element: NodeRef) -> Option<AriaRole> {
        look_up_role(self.main_thread, element, &mut self.role_lookup)
    }

    /// Sets `used_title` where the tooltip attribute of `root_node` supplies the text alternative.
    // https://www.w3.org/TR/accname-1.2/#computation-steps
    fn name_or_description(
        &mut self,
        root_node: NodeRef,
        is_descendant: IsDescendant,
        used_title: Option<&mut bool>,
    ) -> Vec<u16> {
        // The text alternative for a given element is computed as follows:
        // 1. Set the root node to the given element, the current node to the root node, and the total accumulated text to the
        //    empty string (""). If the root node's role prohibits naming, return the empty string ("").
        let mut total_accumulated_text = Vec::new();
        self.visited_nodes.insert(root_node.pointer());

        if root_node.is_element() {
            let element = root_node;
            // 2. Compute the text alternative for the current node:

            // A. Hidden Not Referenced: If the current node is hidden and is:
            // i. Not part of an aria-labelledby or aria-describedby traversal, where the node directly referenced by that
            //    relation was hidden.
            // ii. Nor part of a native host language text alternative element (e.g. label in HTML) or attribute traversal,
            //     where the root of that traversal was hidden.
            // Return the empty string.
            //
            // NOTE: Nodes with CSS properties display:none, visibility:hidden, visibility:collapse or content-visibility:hidden:
            //       They are considered hidden, as they match the guidelines "not perceivable" and "explicitly hidden".
            //
            // AD-HOC: We don’t implement this step here — because strictly implementing this would cause us to return early
            // whenever encountering a node (element, actually) that “is hidden and is not directly referenced by
            // aria-labelledby or aria-describedby”, without traversing down through that element’s subtree to see if it has
            // (1) any descendant elements that are directly referenced and/or (2) any un-hidden nodes. So we instead (in
            // substep G below) traverse upward through ancestor nodes of every text node, and check in that way to do the
            // equivalent of what this step seems to have been intended to do.
            // https://github.com/w3c/aria/issues/2387
            // NB: Such an element supplies nothing itself, so only step F applies to it. And it doesn't count as visited
            //     afterward, nor does its text, so that a reference to it can still use them.
            if is_descendant == IsDescendant::Yes && self.is_hidden_and_not_referenced(element) {
                let text = self.text_from_content(element);
                self.visited_nodes.remove(&element.pointer());
                return text;
            }

            // B. Otherwise:
            // - if computing a name, and the current node has an aria-labelledby attribute that contains at least one valid
            //   IDREF, and the current node is not already part of an aria-labelledby traversal, process its IDREFs in the
            //   order they occur:
            // - or, if computing a description, and the current node has an aria-describedby attribute that contains at least
            //   one valid IDREF, and the current node is not already part of an aria-describedby traversal, process its IDREFs
            //   in the order they occur:
            // NB: We take the elements an IDREF refers to as the attr-associated elements of the attribute, so that the
            //     elements set through ariaLabelledByElements, ariaDescribedByElements and ElementInternals count too.
            //     Only names are computed, as the accessible description is the text alternatives of the elements that
            //     aria-describedby refers to, see accessible_description().
            // SAFETY: The call is made on the main thread.
            let result = unsafe {
                with_rooted_node_list(|referenced_elements| {
                    if self.is_in_reference_traversal {
                        return None;
                    }
                    self.sources
                        .note_references(self.main_thread, element, ReflectedElementsAttribute::AriaLabelledBy);
                    append_elements_referred_to(
                        self.main_thread,
                        element,
                        ReflectedElementsAttribute::AriaLabelledBy,
                        referenced_elements,
                    );
                    if referenced_elements.is_empty() {
                        return None;
                    }

                    // i. Set the accumulated text to the empty string.
                    total_accumulated_text.clear();

                    // ii. For each IDREF:
                    for index in 0..referenced_elements.len() {
                        let node = referenced_elements.get(index);
                        // AD-HOC: The “For each IDREF” substep in the spec doesn’t seem to explicitly require the following
                        // check for an aria-label value; but the “div group explicitly labelledby self and heading” subtest at
                        // https://wpt.fyi/results/accname/name/comp_labelledby.html won’t pass unless we do this check.
                        // https://github.com/w3c/aria/issues/2388
                        if self.visited_nodes.contains(&node.pointer()) {
                            if let Some(label) = self.non_blank_aria_label(node) {
                                total_accumulated_text.push(u16::from(b' '));
                                append_string(&mut total_accumulated_text, &label);
                            }
                            continue;
                        }

                        // a. Set the current node to the node referenced by the IDREF.
                        // b. Compute the text alternative of the current node beginning with step 2. Set the result to that text alternative.
                        // NB: IsDescendant::Yes is what lets step F below take the referenced node's content whatever its role
                        // is, as Gecko (nsTextEquivUtils::GetTextEquivFromIDRefs appends every referenced node's content thru
                        // AppendTextEquivFromContent) and Blink (AXNodeObject::ShouldIncludeContentInTextAlternative takes any
                        // aria_label_or_description_root) do. Step F itself never looks for references — so a referenced node
                        // computing its own name gets its content only if its role allows name from content.
                        self.is_in_reference_traversal = true;
                        let result = self.text_alternative_of_traversal_root(node);
                        self.is_in_reference_traversal = false;
                        // c. Append the result, with a space, to the accumulated text.
                        total_accumulated_text.push(u16::from(b' '));
                        total_accumulated_text.extend_from_slice(&result);
                    }

                    // iii. Return the accumulated text if it is not the empty string ("").
                    let accumulated_text = core::mem::take(&mut total_accumulated_text);
                    (!accumulated_text
                        .iter()
                        .all(|&unit| character_types::is_ascii_whitespace(unit)))
                    .then_some(accumulated_text)
                })
            };
            if let Some(result) = result {
                return result;
            }

            // C. Embedded Control: Otherwise, if the current node is a control embedded within the label (e.g. any element
            //    directly referenced by aria-labelledby) for another widget, where the user can adjust the embedded control's
            //    value, then return the embedded control as part of the text alternative in the following manner:
            // AD-HOC: The spec returns the value of the control even if it's empty. We go on to the next steps then, so that
            //         an empty control still contributes its own label.
            if is_descendant == IsDescendant::Yes
                && let Some(value) = self.embedded_control_value(element)
                && !value.iter().all(|&unit| character_types::is_ascii_whitespace(unit))
            {
                return value;
            }

            // D. AriaLabel: Otherwise, if the current node has an aria-label attribute whose value is not undefined, not
            //    the empty string, nor, when trimmed of whitespace, is not the empty string:
            //
            // AD-HOC: We’ve reordered substeps C and D from https://w3c.github.io/accname/#step2 — because
            // the more-specific per-HTML-element requirements at https://w3c.github.io/html-aam/#accname-computation
            // necessitate doing so, and the “input with label for association is superceded by aria-label” subtest at
            // https://wpt.fyi/results/accname/name/comp_label.html won’t pass unless we do this reordering.
            // Spec PR: https://github.com/w3c/aria/pull/2377
            if let Some(label) = self.non_blank_aria_label(element) {
                // TODO: - If traversal of the current node is due to recursion and the current node is an embedded control as defined in step 2E, ignore aria-label and skip to rule 2E.
                // https://github.com/w3c/aria/pull/2385 and https://github.com/w3c/accname/issues/173
                if !element.class_id().is_a(NodeClassId::HTMLSlotElement) {
                    return to_vec(&label);
                }
            }

            // E. Host Language Label: Otherwise, if the current node's native markup provides an attribute (e.g. alt) or
            //    element (e.g. HTML label or SVG title) that defines a text alternative, return that alternative in the form
            //    of a flat string as defined by the host language.
            //
            // https://w3c.github.io/html-aam/#accname-computation
            // Otherwise use the associated label element(s) accessible name(s) - if more than one label is associated;
            // concatenate by DOM order, delimited by spaces.
            if is_labelable(element) {
                let name = self.name_from_labels(element);
                if !name.iter().all(|&unit| character_types::is_ascii_whitespace(unit)) {
                    return name;
                }
            }

            // https://w3c.github.io/html-aam/#img-element-accessible-name-computation
            // use alt attribute, even if its value is the empty string.
            // See also https://wpt.fyi/results/accname/name/comp_tooltip.tentative.html.
            if element.class_id().is_a(NodeClassId::HTMLImageElement)
                && let Some(alt) = self.attribute_value(element, ak::fly_string_raw!("alt"))
            {
                return alt;
            }

            // https://w3c.github.io/svg-aam/#mapping_additional_nd
            if element.class_id().is_a(NodeClassId::SVGElement) {
                // If the current node has at least one direct child title element, select the appropriate title based on
                // the language rules for the SVG specification, and return the title text alternative as a flat string.
                if let Some(title) = first_child_of_class(element, NodeClassId::SVGTitleElement) {
                    return to_vec(&self.text_content(title));
                }

                // If the current node is a link, and there was no child title element, but it has an xlink:title attribute,
                // return the value of that attribute.
                if let Some(title) = self.xlink_title(element) {
                    return title;
                }
            }

            // https://w3c.github.io/html-aam/#table-element-accessible-name-computation
            // 2. If the accessible name is still empty, then: if the table element has a child that is a caption element,
            //    then use the subtree of the first such element.
            if element.class_id().is_a(NodeClassId::HTMLTableElement)
                && let Some(text) = self.text_of_first_shown_child(element, NodeClassId::HTMLTableCaptionElement)
            {
                return text;
            }

            // https://w3c.github.io/html-aam/#fieldset-element-accessible-name-computation
            // 2. If the accessible name is still empty, then: if the fieldset element has a child that is a legend element,
            //    then use the subtree of the first such element.
            if element.class_id().is_a(NodeClassId::HTMLFieldSetElement)
                && let Some(text) = self.text_of_first_shown_child(element, NodeClassId::HTMLLegendElement)
            {
                return text;
            }

            if element.class_id().is_a(NodeClassId::HTMLInputElement) {
                let type_state = type_state(element);
                // https://w3c.github.io/html-aam/#input-type-button-input-type-submit-and-input-type-reset-accessible-name-computation
                // 3. Otherwise use the value attribute.
                if matches!(
                    type_state,
                    INPUT_TYPE_STATE_BUTTON | INPUT_TYPE_STATE_SUBMIT_BUTTON | INPUT_TYPE_STATE_RESET_BUTTON
                ) && let Some(value) = self.attribute_value(element, ak::fly_string_raw!("value"))
                {
                    return value;
                }

                // https://w3c.github.io/html-aam/#input-type-image-accessible-name-computation
                // 3. Otherwise use alt attribute if present and its value is not the empty string.
                if type_state == INPUT_TYPE_STATE_IMAGE_BUTTON
                    && let Some(alt) = self.attribute_value(element, ak::fly_string_raw!("alt"))
                {
                    return alt;
                }
            }

            // F. Name From Content: Otherwise, if the current node's role allows name from content, or if the current node
            //    is referenced by aria-labelledby, aria-describedby, or is a native host language text alternative element
            //    (e.g. label in HTML), or is a descendant of a native host language text alternative element:
            // NB: "Is referenced by aria-labelledby, aria-describedby" holds only inside such a traversal, and step B's
            // IDREF loop passes IsDescendant::Yes to say so. A document-wide scan for references (Element::is_referenced())
            // here would name the referenced node itself as well: A paragraph an aria-describedby points at would carry its
            // text as its own name, which a screen reader then announces on top of the text. Gecko, WebKit and Blink all
            // give such a node no name of its own: nsTextEquivUtils::GetNameFromSubtree needs an eNameFromSubtreeRule role,
            // AccessibilityObject::dependsOnTextUnderElement() is a switch over the roles that name from content, and
            // AXNodeObject::ShouldIncludeContentInTextAlternative needs SupportsNameFromContents() when there's no
            // aria_label_or_description_root.
            // AD-HOC: The spec doesn't exclude select elements. But the options of one are its choices rather than its text, so
            //         only step 2C uses them.
            if !element.class_id().is_a(NodeClassId::HTMLSelectElement)
                && (is_descendant == IsDescendant::Yes
                    || (!self.only_names_from_author && self.role(element).is_some_and(allows_name_from_content)))
            {
                total_accumulated_text = self.text_from_content(element);

                // v. Return the accumulated text if it is not the empty string ("").
                // AD-HOC: Spaces alone, as an empty block adds, don't keep the tooltip of step I from naming the element.
                if !total_accumulated_text
                    .iter()
                    .all(|&unit| character_types::is_ascii_whitespace(unit))
                {
                    return total_accumulated_text;
                }

                // Important: Each node in the subtree is consulted only once. If text has been collected from a descendant,
                // but is referenced by another IDREF in some descendant node, then that second, or subsequent, reference is
                // not followed. This is done to avoid infinite loops.
            }
        }

        // G. Text Node: Otherwise, if the current node is a Text Node, return its textual contents.
        //
        // AD-HOC: The spec doesn’t require ascending through the parent node and ancestor nodes of every text node we
        // reach — the way we’re doing there. But we implement it this way because the spec algorithm as written doesn’t
        // appear to achieve what it seems to be intended to achieve. Specifically, the spec algorithm as written doesn’t
        // cause traversal through element subtrees in way that’s necessary to check for descendants that are referenced by
        // aria-labelledby or aria-describedby and/or un-hidden. See the comment for substep A above.
        if is_text(root_node) {
            if let Some(text) = self.text_alternative(root_node) {
                return text;
            }
            self.visited_nodes.remove(&root_node.pointer());
        }

        // H. Otherwise, if the current node is a descendant of an element whose Accessible Name or Accessible Description
        //    is being computed, and contains descendants, proceed to 2F.i.
        //
        // AD-HOC: We don’t implement this step here — because is essentially unreachable code in the spec algorithm.
        // We could never get here without descending through every subtree of an element whose Accessible Name or
        // Accessible Description is being computed. And in our implementation of substep F about, we’re anyway already
        // recursively descending through all the child nodes of every element whose Accessible Name or Accessible
        // Description is being computed, in a way that never leads to this substep H every being hit.

        // I. Otherwise, if the current node has a Tooltip attribute, return its value.
        //
        // https://www.w3.org/TR/accname-1.2/#dfn-tooltip-attribute
        // Any host language attribute that would result in a user agent generating a tooltip such as in response to a mouse
        // hover in desktop user agents.
        // FIXME: Support SVG tooltips and CSS tooltips
        if root_node.class_id().is_a(NodeClassId::HTMLElement)
            && let Some(tooltip) = self.attribute_value(root_node, ak::fly_string_raw!("title"))
            && !tooltip.is_empty()
        {
            if let Some(used_title) = used_title {
                *used_title = true;
            }
            return tooltip;
        }

        // 3. After all steps are completed, the total accumulated text is used as the accessible name or accessible description
        //    of the element that initiated the computation.
        total_accumulated_text
    }

    /// The text alternatives of the generated content and the rendered children of `element`, for step 2F.
    fn text_from_content(&mut self, element: NodeRef) -> Vec<u16> {
        // i. Set the accumulated text to the empty string.
        let mut total_accumulated_text = Vec::new();

        // ii. Name From Generated Content: Check for CSS generated textual content associated with the current node
        //     and include it in the accumulated text. The CSS ::before and ::after pseudo elements [CSS2] can provide
        //     textual content for elements that have a content model.
        // a. For ::before pseudo elements, User agents MUST prepend CSS textual content, without a space, to the textual
        //    content of the current node.
        // b. For ::after pseudo elements, User agents MUST append CSS textual content, without a space, to the textual
        //    content of the current node. NOTE: The code for handling the ::after pseudo elements case is further below,
        //    following the “iii. For each child node of the current node” code.
        self.append_generated_content(&mut total_accumulated_text, element, GENERATED_FOR_BEFORE);

        // SAFETY: The call is made on the main thread.
        unsafe {
            with_rooted_node_list(|child_nodes| {
                self.rendered_child_nodes(element, child_nodes);

                // iv. Name From Each Child: For each rendered child node of the current node
                let mut previous_is_set_apart = false;
                for index in 0..child_nodes.len() {
                    let child_node = child_nodes.get(index);
                    if !child_node.is_element() && !is_text(child_node) {
                        continue;
                    }
                    if self.visited_nodes.contains(&child_node.pointer()) {
                        continue;
                    }

                    // a. Set the current node to the child node.
                    // b. Compute the text alternative of the current node beginning with step 2. Set the result to that text alternative.
                    let result = self.name_or_description(child_node, IsDescendant::Yes, None);

                    // J. Append a space character and the result of each step above to the total accumulated text.
                    // AD-HOC: The spec adds a space before every result. But that would split words that inline elements
                    //         are part of, so only a child that's set apart from the text around it gets spaces, on
                    //         both sides.
                    let is_set_apart = self.is_set_apart(child_node, &result);
                    if is_set_apart || previous_is_set_apart {
                        total_accumulated_text.push(u16::from(b' '));
                    }
                    previous_is_set_apart = is_set_apart;

                    // c. Append the result to the accumulated text.
                    total_accumulated_text.extend_from_slice(&result);
                }
                if previous_is_set_apart {
                    total_accumulated_text.push(u16::from(b' '));
                }
            });
        }

        // NOTE: See step ii.b above.
        self.append_generated_content(&mut total_accumulated_text, element, GENERATED_FOR_AFTER);
        total_accumulated_text
    }

    /// The text alternative of the first child of `element` of the class `class_id` that isn't hidden, for step 2E.
    fn text_of_first_shown_child(&mut self, element: NodeRef, class_id: NodeClassId) -> Option<Vec<u16>> {
        self.updated_layout(element);
        let child = element
            .children()
            .find(|&child| child.class_id().is_a(class_id) && !self.is_hidden_and_not_referenced(child))?;
        let text = self.name_or_description(child, IsDescendant::Yes, None);
        (!text.iter().all(|&unit| character_types::is_ascii_whitespace(unit))).then_some(text)
    }

    /// The text alternatives of the labels of `control` that aren't hidden, for step 2E.
    fn name_from_labels(&mut self, control: NodeRef) -> Vec<u16> {
        let control_id = unique_id(self.main_thread, control);
        self.sources.labeled_controls.push(control_id);
        // NB: A label whose for attribute holds the control's ID is another element's if that comes first with the ID.
        let id = as_element(self.main_thread, control).id();
        self.sources.ids.extend(id.map(|id| id.to_fly_string()));
        let mut name = Vec::new();
        // SAFETY: The call is made on the main thread.
        unsafe {
            with_rooted_node_list(|labels| {
                for_each_label(self.main_thread, control, |label| {
                    labels.push(label);
                });
                for index in 0..labels.len() {
                    let label = labels.get(index);
                    self.sources.labels.push(unique_id(self.main_thread, label));
                    if self.visited_nodes.contains(&label.pointer()) {
                        continue;
                    }
                    self.updated_layout(label);
                    // AD-HOC: Step 2A uses the content of a label that's hidden itself. But the html-aam tests expect
                    //         no name from such a label, nor from such a caption or legend.
                    //         https://github.com/w3c/html-aam/pull/533
                    if self.is_hidden_and_not_referenced(label) {
                        continue;
                    }
                    let text = self.name_or_description(label, IsDescendant::Yes, None);
                    if !name.is_empty() {
                        name.push(u16::from(b' '));
                    }
                    name.extend_from_slice(&text);
                }
            });
        }
        name
    }

    /// The value of `control` where it's a control whose value the user can adjust, for step 2C.
    fn embedded_control_value(&mut self, control: NodeRef) -> Option<Vec<u16>> {
        let is_input = control.class_id().is_a(NodeClassId::HTMLInputElement);
        let is_select = control.class_id().is_a(NodeClassId::HTMLSelectElement);
        let mut value = Vec::new();
        match self.role(control)? {
            // i. Textbox: If the embedded control has role textbox, return its value.
            // ii. Combobox/Listbox: If the embedded control has role combobox or listbox, return the text alternative of
            //     the chosen option.
            // NB: The searchbox role is a kind of textbox.
            AriaRole::textbox | AriaRole::searchbox | AriaRole::combobox if is_input => {
                value = self.input_value(control);
            }
            AriaRole::combobox | AriaRole::listbox if is_select => {
                let mut options = Vec::new();
                select::for_each_option(control, |option| {
                    if option::selectedness(option) {
                        let label = self
                            .non_blank_aria_label(option)
                            .unwrap_or_else(|| option::display_label(self.main_thread, option));
                        options.push(to_vec(&label));
                    }
                    true
                });
                value = options.join(&u16::from(b' '));
            }
            AriaRole::textbox | AriaRole::searchbox | AriaRole::combobox => {
                value = self.text_from_content(control);
            }
            AriaRole::listbox => {
                let mut options = Vec::new();
                self.append_selected_options(&mut options, control);
                value = options.join(&u16::from(b' '));
            }
            // iii. Range: If the embedded control has role range (e.g., a spinbutton or slider):
            AriaRole::spinbutton | AriaRole::slider => {
                // a. If the aria-valuetext property is present, return its value,
                if let Some(valuetext) = self.aria_value(control, ak::fly_string_raw!("aria-valuetext")) {
                    append_string(&mut value, &valuetext);
                }
                // b. Otherwise, if the aria-valuenow property is present, return its value,
                else if let Some(valuenow) = self.aria_value(control, ak::fly_string_raw!("aria-valuenow")) {
                    append_string(&mut value, &valuenow);
                }
                // c. Otherwise, use the value as specified by a host language attribute.
                else if is_input {
                    value = self.input_value(control);
                }
            }
            _ => return None,
        }
        Some(value)
    }

    /// The names of the selected options among the children of `parent`, and in the groups among them.
    fn append_selected_options(&mut self, options: &mut Vec<Vec<u16>>, parent: NodeRef) {
        let mut next_child = parent.first_child();
        while let Some(child) = next_child {
            next_child = child.next_sibling();
            if !child.is_element() {
                continue;
            }
            match self.role(child) {
                Some(AriaRole::group) => self.append_selected_options(options, child),
                Some(AriaRole::option)
                    if self
                        .aria_value(child, ak::fly_string_raw!("aria-selected"))
                        .is_some_and(|selected| units_equal_ascii(selected.as_units(), "true")) =>
                {
                    options.push(self.name_or_description(child, IsDescendant::Yes, None));
                }
                _ => {}
            }
        }
    }

    /// The xlink:title attribute of `element`.
    fn xlink_title(&self, element: NodeRef) -> Option<Vec<u16>> {
        let element = element.read(self.main_thread).as_element()?;
        let attribute = element.attributes().iter().find(|attribute| {
            let name = attribute.name().parts();
            name.namespace()
                .is_some_and(|namespace| units_equal_ascii(namespace.units(), XLINK_NAMESPACE))
                && name.local_name().raw_identity() == ak::fly_string_raw!("title")
        })?;
        let mut text = Vec::new();
        push_units(&mut text, attribute.value().units());
        Some(text)
    }

    /// iii. Determine Child Nodes: Determine the rendered child nodes of the current node:
    fn rendered_child_nodes(&mut self, element: NodeRef, child_nodes: &mut RootedNodes<'_>) {
        // a. If the current node has an attached shadow root, set the rendered child nodes to be the child nodes of
        //    the shadow root.
        // c. [Otherwise,] set the rendered child nodes to be the child nodes of the current node.
        let parent = element
            .shadow_root()
            .filter(|shadow_root| shadow_root.is_connected())
            .unwrap_or(element);

        // b. Otherwise, if the current node is a slot with assigned nodes, set the rendered child nodes to be the
        //    assigned nodes of the current node.
        if element.class_id().is_a(NodeClassId::HTMLSlotElement) {
            if element.root().is_shadow_root() {
                slots::assign_slottables_if_needed(self.main_thread, element.root());
            }
            let assigned_node_count = slots::assigned_node_count(element);
            if assigned_node_count != 0 {
                for index in 0..assigned_node_count {
                    child_nodes.push(slots::assigned_node(element, index));
                }
                return;
            }
        }

        let mut next_child = parent.first_child();
        while let Some(child) = next_child {
            next_child = child.next_sibling();
            child_nodes.push(child);
        }
    }
}

/// The result of the name and description computation is a flat string: "A string of characters where all carriage
/// returns, newlines, tabs, and form-feeds are replaced with a single space, and multiple spaces are reduced to a single
/// space." The accumulated text isn't one yet — it keeps every space and line break between the pieces that name an
/// element, since a text node with no layout node contributes its raw data.
/// https://www.w3.org/TR/accname-1.2/#terminology
///
/// AD-HOC: The definition doesn't strip the ends, but Gecko/WebKit/Blink all trim before they collapse: Gecko
/// LocalAccessible::DirectName, WebKit AccessibilityNodeObject::textUnderElement, Blink AXObject::SimplifyName.
fn to_flat_string(text: &[u16]) -> ak::Utf16String {
    ak::Utf16String::from_utf16(&strip_and_collapse_ascii_whitespace(text))
}

/// The accessible name of `node`, and whether its title supplied it.
/// https://www.w3.org/TR/accname-1.2/#mapping_additional_nd_name
pub(crate) fn accessible_name(main_thread: &mut MainThread<'_>, node: NodeRef) -> (ak::Utf16String, bool) {
    accessible_name_with_sources(main_thread, node, &mut TextSources::default())
}

/// The accessible name of `node`, and whether its title supplied it. Notes in `sources` what the name depends on.
pub(crate) fn accessible_name_with_sources(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    sources: &mut TextSources,
) -> (ak::Utf16String, bool) {
    compute_accessible_name(main_thread, node, false, sources)
}

/// Whether `element` has a name from its author: One that its content does not give it.
pub(crate) fn has_name_from_author(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    !compute_accessible_name(main_thread, element, true, &mut TextSources::default())
        .0
        .is_empty()
}

fn compute_accessible_name(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    only_names_from_author: bool,
    sources: &mut TextSources,
) -> (ak::Utf16String, bool) {
    let mut computation = Computation {
        main_thread,
        sources,
        visited_nodes: HashSet::new(),
        role_lookup: RoleLookup::new(NameCheck::NamingAttributes),
        only_names_from_author,
        is_in_reference_traversal: false,
        is_in_hidden_traversal: false,
    };
    // User agents MUST compute an accessible name using the rules outlined below in the section titled Accessible Name and Description Computation.
    let mut name_used_title = false;
    let name = computation.name_or_description(node, IsDescendant::No, Some(&mut name_used_title));
    (to_flat_string(&name), name_used_title)
}

/// The accessible description of `node`, given whether its title supplied its name. Notes in `sources` what the
/// description depends on.
/// https://www.w3.org/TR/accname-1.2/#mapping_additional_nd_description
pub(crate) fn accessible_description(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    name_used_title: bool,
    sources: &mut TextSources,
) -> ak::Utf16String {
    // If aria-describedby is present, user agents MUST compute the accessible description by concatenating the text alternatives for elements referenced by an aria-describedby attribute on the current element.
    // The text alternatives for the referenced elements are computed using a number of methods, outlined below in the section titled Accessible Name and Description Computation.
    if !node.is_element() {
        return ak::Utf16String::default();
    }

    sources.note_references(main_thread, node, ReflectedElementsAttribute::AriaDescribedBy);
    let mut computation = Computation {
        main_thread,
        sources,
        visited_nodes: HashSet::new(),
        role_lookup: RoleLookup::new(NameCheck::NamingAttributes),
        only_names_from_author: false,
        is_in_reference_traversal: true,
        is_in_hidden_traversal: false,
    };
    // SAFETY: The call is made on the main thread.
    let builder = unsafe {
        with_rooted_node_list(|described_by_elements| {
            append_elements_referred_to(
                computation.main_thread,
                node,
                ReflectedElementsAttribute::AriaDescribedBy,
                described_by_elements,
            );
            if described_by_elements.is_empty() {
                return None;
            }
            let mut builder = Vec::new();
            for index in 0..described_by_elements.len() {
                // Compute the text alternative (name) of the referenced element — not its description. The spec says to use
                // the "text alternative computation" for referenced elements. IsDescendant::Yes marks this as an
                // aria-describedby traversal, so step 2F takes the referenced element's content whatever its role — see the
                // notes at step 2B and step 2F in name_or_description().
                let description = computation.text_alternative_of_traversal_root(described_by_elements.get(index));
                if !description.is_empty() {
                    if !builder.is_empty() {
                        builder.push(u16::from(b' '));
                    }
                    builder.extend_from_slice(&description);
                }
            }
            Some(builder)
        })
    };
    if let Some(builder) = builder {
        return to_flat_string(&builder);
    }

    if let Some(description) = computation.aria_value(node, ak::fly_string_raw!("aria-description")) {
        return to_flat_string(&to_vec(&description));
    }
    // https://www.w3.org/TR/html-aam-1.0/#accdesc-computation
    // 3. Otherwise, use the flat string of the title attribute if it was not used as the accessible name for the element.
    if !name_used_title
        && node.class_id() == NodeClassId::HTMLButtonElement
        && let Some(title) = computation.attribute_value(node, ak::fly_string_raw!("title"))
    {
        return to_flat_string(&title);
    }
    ak::Utf16String::default()
}
