/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The accessible name and description computation.
//! https://www.w3.org/TR/accname-1.2/#mapping_additional_nd_te

use core::ffi::c_void;
use std::collections::HashSet;

use ak::Utf16StringUnits;

use crate::dom::element_core::INPUT_TYPE_STATE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_IMAGE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_RESET_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_SUBMIT_BUTTON;
use crate::dom::hooks;
use crate::dom::hooks::AccessibleNameElements;
use crate::dom::hooks::AccessibleNameStep;
use crate::dom::hooks::AriaStep;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodePointer;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::descendant_text_content;
use crate::dom::rooted_nodes::RootedNodes;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::dom::slots;
use crate::dom::strings::units_equal_ascii;
use crate::html::aria_role::AriaRole;
use crate::html::aria_role::role_from_raw;
use crate::html::input_state::type_state;
use crate::html::presentational_hints::attribute;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";

#[derive(Clone, Copy, PartialEq, Eq)]
enum IsDescendant {
    No,
    Yes,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShouldComputeRole {
    No,
    Yes,
}

fn append_units(text: &mut Vec<u16>, units: Utf16StringUnits<'_>) {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            text.extend(units.iter().map(|&unit| u16::from(unit)));
        }
        Utf16StringUnits::Utf16(units) => text.extend_from_slice(units),
    }
}

fn append_string(text: &mut Vec<u16>, string: &ak::Utf16String) {
    append_units(text, string.as_units());
}

fn to_vec(string: &ak::Utf16String) -> Vec<u16> {
    let mut text = Vec::with_capacity(string.length_in_code_units());
    append_string(&mut text, string);
    text
}

/// AK's is_ascii_space(), which Utf16View::is_ascii_whitespace() asks of each code unit.
fn is_ascii_space(unit: u16) -> bool {
    matches!(unit, 0x09..=0x0D | 0x20)
}

fn is_ascii_whitespace(units: Utf16StringUnits<'_>) -> bool {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            units.iter().all(|&unit| is_ascii_space(u16::from(unit)))
        }
        Utf16StringUnits::Utf16(units) => units.iter().all(|&unit| is_ascii_space(unit)),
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

/// The first child of `parent` of the class `class_id`.
fn first_child_of_class(parent: NodeRef, class_id: NodeClassId) -> Option<NodeRef> {
    core::iter::successors(parent.first_child(), |child| child.next_sibling())
        .find(|child| child.class_id().is_a(class_id))
}

fn is_text(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::Text)
}

struct Computation<'a, 'b> {
    main_thread: &'a mut MainThread<'b>,
    /// The context of the computation that C++ began, which it reads as the hooks ask it about nodes.
    context: *const c_void,
    visited_nodes: HashSet<NodePointer>,
}

impl Computation<'_, '_> {
    fn step(&mut self, node: NodeRef, step: AccessibleNameStep) -> Option<ak::Utf16String> {
        hooks::accessible_name_step(self.main_thread, self.context, node, step)
    }

    fn role(&mut self, element: NodeRef, step: AriaStep) -> Option<AriaRole> {
        role_from_raw(hooks::aria_step(self.main_thread, element, step))
    }

    /// The aria-label of `element`, or its default semantics for it, where it is not undefined, not the empty string,
    /// nor ASCII whitespace alone.
    fn non_blank_aria_label(&mut self, element: NodeRef) -> Option<ak::Utf16String> {
        self.step(element, AccessibleNameStep::AriaLabel)
            .filter(|label| !label.is_empty() && !is_ascii_whitespace(label.as_units()))
    }

    fn attribute_value(&self, element: NodeRef, name: &str) -> Option<Vec<u16>> {
        let element = element.read(self.main_thread).as_element()?;
        attribute(element, name).map(|value| {
            let mut text = Vec::new();
            append_units(&mut text, value.units());
            text
        })
    }

    fn has_attribute(&self, element: NodeRef, name: &str) -> bool {
        element
            .read(self.main_thread)
            .as_element()
            .is_some_and(|element| attribute(element, name).is_some())
    }

    fn has_local_name(&self, element: NodeRef, local_name: &str) -> bool {
        element
            .read(self.main_thread)
            .as_element()
            .is_some_and(|element| units_equal_ascii(element.local_name().units(), local_name))
    }

    fn text_content(&self, node: NodeRef) -> ak::Utf16String {
        descendant_text_content(self.main_thread, node)
    }

    fn append_data(&self, text: &mut Vec<u16>, node: NodeRef) {
        append_units(text, node.read(self.main_thread).data().units());
    }

    /// The value of an input element that has a value attribute.
    fn append_input_value_if_specified(&mut self, builder: &mut Vec<u16>, input: NodeRef) {
        if self.has_attribute(input, "value")
            && let Some(value) = self.step(input, AccessibleNameStep::InputValue)
        {
            append_string(builder, &value);
        }
    }

    /// Sets `used_title` where the tooltip attribute of `root_node` supplies the text alternative.
    // https://www.w3.org/TR/accname-1.2/#computation-steps
    fn name_or_description(
        &mut self,
        root_node: NodeRef,
        is_descendant: IsDescendant,
        should_compute_role: ShouldComputeRole,
        used_title: Option<&mut bool>,
    ) -> Vec<u16> {
        // The text alternative for a given element is computed as follows:
        // 1. Set the root node to the given element, the current node to the root node, and the total accumulated text to the
        //    empty string (""). If the root node's role prohibits naming, return the empty string ("").
        let mut total_accumulated_text = Vec::new();
        self.visited_nodes.insert(root_node.pointer());

        if root_node.is_element() {
            let element = root_node;
            let mut role = None;
            // Per https://w3c.github.io/aria/#document-handling_author-errors_roles, determining whether to ignore certain
            // specified landmark roles requires first determining, in the ARIAMixin code, whether the element for which the
            // role is specified has an accessible name — that is, calling into this name_or_description code. But if we
            // then try to retrieve a role for such elements here, that’d then end up calling right back into this
            // name_or_description code — which would cause the calls to loop infinitely. So to avoid that, the caller
            // in the ARIAMixin code can pass the shouldComputeRole parameter to indicate we must skip the role lookup.
            if should_compute_role == ShouldComputeRole::Yes {
                role = self.role(element, AriaStep::RoleFromRoleAttribute);
            }
            // Per https://w3c.github.io/html-aam/#el-aside and https://w3c.github.io/html-aam/#el-section, computing a
            // default role for an aside element or section element requires first computing its accessible name — that is,
            // calling into this name_or_description code. But if we then try to determine a default role for the aside
            // element or section element here, that’d then end up calling right back into this name_or_description code —
            // which would cause the calls to loop infinitely. So to avoid that, we only compute a default role here if this
            // isn’t an aside element or section element.
            // https://github.com/w3c/aria/issues/2391
            if role.is_none() && !self.has_local_name(element, "aside") && !self.has_local_name(element, "section") {
                role = self.role(element, AriaStep::DefaultRole);
            }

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
                    hooks::accessible_name_elements(
                        self.main_thread,
                        element,
                        AccessibleNameElements::LabelledBy,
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
                        if let Some(label) = self.non_blank_aria_label(node) {
                            total_accumulated_text.push(u16::from(b' '));
                            append_string(&mut total_accumulated_text, &label);
                        }
                        if self.visited_nodes.contains(&node.pointer()) {
                            continue;
                        }

                        // a. Set the current node to the node referenced by the IDREF.
                        // b. Compute the text alternative of the current node beginning with step 2. Set the result to that text alternative.
                        // NB: IsDescendant::Yes is what lets step F below take the referenced node's content whatever its role
                        // is, as Gecko (nsTextEquivUtils::GetTextEquivFromIDRefs appends every referenced node's content thru
                        // AppendTextEquivFromContent) and Blink (AXNodeObject::ShouldIncludeContentInTextAlternative takes any
                        // aria_label_or_description_root) do. Step F itself never looks for references — so a referenced node
                        // computing its own name gets its content only if its role allows name from content.
                        let result = self.name_or_description(node, IsDescendant::Yes, ShouldComputeRole::Yes, None);
                        // c. Append the result, with a space, to the accumulated text.
                        total_accumulated_text.push(u16::from(b' '));
                        total_accumulated_text.extend_from_slice(&result);
                    }

                    // iii. Return the accumulated text.
                    // AD-HOC: This substep in the spec doesn’t seem to explicitly require the following check for an aria-label
                    // value; but the “button's hidden referenced name (visibility:hidden) with hidden aria-labelledby traversal
                    // falls back to aria-label” subtest at https://wpt.fyi/results/accname/name/comp_labelledby.html won’t pass
                    // unless we do this check.
                    // https://github.com/w3c/aria/issues/2388
                    if total_accumulated_text.iter().all(|&unit| is_ascii_space(unit))
                        && let Some(label) = self.non_blank_aria_label(element)
                    {
                        return Some(to_vec(&label));
                    }
                    Some(core::mem::take(&mut total_accumulated_text))
                })
            };
            if let Some(result) = result {
                return result;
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

            // C. Embedded Control: Otherwise, if the current node is a control embedded within the label (e.g. any element
            //    directly referenced by aria-labelledby) for another widget, where the user can adjust the embedded control's
            //    value, then return the embedded control as part of the text alternative in the following manner:
            if element.class_id().is_a(NodeClassId::HTMLElement) {
                // SAFETY: The call is made on the main thread.
                let result = unsafe {
                    with_rooted_node_list(|labels| {
                        hooks::accessible_name_elements(
                            self.main_thread,
                            element,
                            AccessibleNameElements::Labels,
                            labels,
                        );
                        if labels.is_empty() {
                            return None;
                        }
                        Some(self.embedded_control_text(element, labels))
                    })
                };
                if let Some(result) = result {
                    return result;
                }
            }

            // E. Host Language Label: Otherwise, if the current node's native markup provides an attribute (e.g. alt) or
            //    element (e.g. HTML label or SVG title) that defines a text alternative, return that alternative in the form
            //    of a flat string as defined by the host language.
            // TODO: Confirm (through existing WPT test cases) whether HTMLLabelElement is already handled (by the code for
            // step C. “Embedded Control” above) in conformance with the spec requirements — and if not, then add handling.
            //
            // https://w3c.github.io/html-aam/#img-element-accessible-name-computation
            // use alt attribute, even if its value is the empty string.
            // See also https://wpt.fyi/results/accname/name/comp_tooltip.tentative.html.
            if element.class_id().is_a(NodeClassId::HTMLImageElement)
                && let Some(alt) = self.attribute_value(element, "alt")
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
                && let Some(caption) = first_child_of_class(element, NodeClassId::HTMLTableCaptionElement)
            {
                return to_vec(&self.text_content(caption));
            }

            // https://w3c.github.io/html-aam/#fieldset-element-accessible-name-computation
            // 2. If the accessible name is still empty, then: if the fieldset element has a child that is a legend element,
            //    then use the subtree of the first such element.
            if element.class_id().is_a(NodeClassId::HTMLFieldSetElement)
                && let Some(legend) = first_child_of_class(element, NodeClassId::HTMLLegendElement)
            {
                return to_vec(&self.text_content(legend));
            }

            if element.class_id().is_a(NodeClassId::HTMLInputElement) {
                let type_state = type_state(element);
                // https://w3c.github.io/html-aam/#input-type-button-input-type-submit-and-input-type-reset-accessible-name-computation
                // 3. Otherwise use the value attribute.
                if matches!(
                    type_state,
                    INPUT_TYPE_STATE_BUTTON | INPUT_TYPE_STATE_SUBMIT_BUTTON | INPUT_TYPE_STATE_RESET_BUTTON
                ) && let Some(value) = self.attribute_value(element, "value")
                {
                    return value;
                }

                // https://w3c.github.io/html-aam/#input-type-image-accessible-name-computation
                // 3. Otherwise use alt attribute if present and its value is not the empty string.
                if type_state == INPUT_TYPE_STATE_IMAGE_BUTTON
                    && let Some(alt) = self.attribute_value(element, "alt")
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
            if role.is_some_and(allows_name_from_content) || is_descendant == IsDescendant::Yes {
                // i. Set the accumulated text to the empty string.
                total_accumulated_text.clear();

                // ii. Name From Generated Content: Check for CSS generated textual content associated with the current node
                //     and include it in the accumulated text. The CSS ::before and ::after pseudo elements [CSS2] can provide
                //     textual content for elements that have a content model.
                // a. For ::before pseudo elements, User agents MUST prepend CSS textual content, without a space, to the textual
                //    content of the current node.
                // b. For ::after pseudo elements, User agents MUST append CSS textual content, without a space, to the textual
                //    content of the current node. NOTE: The code for handling the ::after pseudo elements case is further below,
                //    following the “iii. For each child node of the current node” code.
                if let Some(text) = self.step(element, AccessibleNameStep::GeneratedContentBefore) {
                    append_string(&mut total_accumulated_text, &text);
                }

                // SAFETY: The call is made on the main thread.
                unsafe {
                    with_rooted_node_list(|child_nodes| {
                        self.rendered_child_nodes(element, child_nodes);

                        // iv. Name From Each Child: For each rendered child node of the current node
                        for index in 0..child_nodes.len() {
                            let child_node = child_nodes.get(index);
                            if !child_node.is_element() && !is_text(child_node) {
                                continue;
                            }
                            let should_add_space = hooks::accessible_name_condition(
                                self.main_thread,
                                self.context,
                                child_node,
                                AccessibleNameStep::ChildTakesSpace,
                            );
                            if self.visited_nodes.contains(&child_node.pointer()) {
                                continue;
                            }

                            // a. Set the current node to the child node.
                            // b. Compute the text alternative of the current node beginning with step 2. Set the result to that text alternative.
                            let result =
                                self.name_or_description(child_node, IsDescendant::Yes, should_compute_role, None);

                            // J. Append a space character and the result of each step above to the total accumulated text.
                            // AD-HOC: Doing the space-adding here is in a different order from what the spec states.
                            if should_add_space {
                                total_accumulated_text.push(u16::from(b' '));
                            }

                            // c. Append the result to the accumulated text.
                            total_accumulated_text.extend_from_slice(&result);
                        }
                    });
                }

                // NOTE: See step ii.b above.
                if let Some(text) = self.step(element, AccessibleNameStep::GeneratedContentAfter) {
                    append_string(&mut total_accumulated_text, &text);
                }

                // v. Return the accumulated text if it is not the empty string ("").
                if !total_accumulated_text.is_empty() {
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
        if is_text(root_node)
            && let Some(text) = self.step(root_node, AccessibleNameStep::TextAlternative)
        {
            return to_vec(&text);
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
            && let Some(tooltip) = self.attribute_value(root_node, "title")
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

    /// The text of the controls embedded in the `labels` of `control`, for step 2C.
    fn embedded_control_text(&mut self, control: NodeRef, labels: &RootedNodes<'_>) -> Vec<u16> {
        let mut builder = Vec::new();
        for index in 0..labels.len() {
            if !builder.is_empty() {
                builder.push(u16::from(b' '));
            }
            let mut next_child = labels.get(index).first_child();
            while let Some(node) = next_child {
                next_child = node.next_sibling();
                // AD-HOC: https://wpt.fyi/results/accname/name/comp_host_language_label.html has “encapsulation”
                // tests, from which can be induced a requirement that when computing the accessible name for a
                // <label>-ed form control (“embedded control”), then any content (text content or attribute values)
                // from the control itself that would otherwise be included in the accessible-name computation for
                // it ancestor <label> must instead be skipped and not included. The HTML-AAM spec seems to maybe
                // be trying to achieve that result by expressing specific steps for each particular type of form
                // control. But what all that reduces/optimizes/simplifies down to is just, “skip over self”.
                // https://github.com/w3c/aria/issues/2389
                if node == control {
                    continue;
                }

                if node.is_element() {
                    let role = self.role(node, AriaStep::RoleOrDefault);
                    let is_input = node.class_id().is_a(NodeClassId::HTMLInputElement);
                    let is_select = node.class_id().is_a(NodeClassId::HTMLSelectElement);

                    if role == Some(AriaRole::textbox) {
                        // i. Textbox: If the embedded control has role textbox, return its value.
                        if is_input {
                            self.append_input_value_if_specified(&mut builder, node);
                        } else {
                            append_string(&mut builder, &self.text_content(node));
                        }
                    } else if role == Some(AriaRole::combobox) {
                        // ii. Combobox/Listbox: If the embedded control has role combobox or listbox, return the text
                        //     alternative of the chosen option.
                        if is_input {
                            self.append_input_value_if_specified(&mut builder, node);
                        } else if is_select {
                            if let Some(value) = self.step(node, AccessibleNameStep::SelectFormValue) {
                                append_string(&mut builder, &value);
                            }
                        } else {
                            append_string(&mut builder, &self.text_content(node));
                        }
                    } else if role == Some(AriaRole::listbox) {
                        // ii. Combobox/Listbox: If the embedded control has role combobox or listbox, return the text
                        //     alternative of the chosen option.
                        if is_select && let Some(value) = self.step(node, AccessibleNameStep::SelectFormValue) {
                            append_string(&mut builder, &value);
                        }
                        let mut next_option = node.first_child();
                        while let Some(child) = next_option {
                            next_option = child.next_sibling();
                            if child.is_element()
                                && self.role(child, AriaStep::RoleOrDefault) == Some(AriaRole::option)
                                && self
                                    .step(child, AccessibleNameStep::AriaSelected)
                                    .is_some_and(|selected| units_equal_ascii(selected.as_units(), "true"))
                            {
                                append_string(&mut builder, &self.text_content(child));
                            }
                        }
                    } else if role == Some(AriaRole::spinbutton) || role == Some(AriaRole::slider) {
                        let aria_valuenow = self.step(node, AccessibleNameStep::AriaValueNow);
                        let aria_valuetext = self.step(node, AccessibleNameStep::AriaValueText);

                        // iii. Range: If the embedded control has role range (e.g., a spinbutton or slider):
                        // a. If the aria-valuetext property is present, return its value,
                        if let Some(valuetext) = aria_valuetext {
                            append_string(&mut builder, &valuetext);
                        }
                        // b. Otherwise, if the aria-valuenow property is present, return its value
                        else if let Some(valuenow) = aria_valuenow {
                            append_string(&mut builder, &valuenow);
                        }
                        // c. Otherwise, use the value as specified by a host language attribute.
                        else if is_input {
                            self.append_input_value_if_specified(&mut builder, node);
                        }
                    }
                } else if is_text(node) {
                    self.append_data(&mut builder, node);
                }
            }
        }
        builder
    }

    /// The xlink:title attribute of `element`.
    fn xlink_title(&self, element: NodeRef) -> Option<Vec<u16>> {
        let element = element.read(self.main_thread).as_element()?;
        let attribute = element.attributes().iter().find(|attribute| {
            let name = attribute.name().parts();
            name.namespace()
                .is_some_and(|namespace| units_equal_ascii(namespace.units(), XLINK_NAMESPACE))
                && units_equal_ascii(name.local_name().units(), "title")
        })?;
        let mut text = Vec::new();
        append_units(&mut text, attribute.value().units());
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
    // https://infra.spec.whatwg.org/#strip-and-collapse-ascii-whitespace
    let is_whitespace = |unit: u16| matches!(unit, 0x09 | 0x0A | 0x0C | 0x0D | 0x20);
    // Replace any sequence of one or more consecutive code points that are ASCII whitespace in the string with a
    // single U+0020 SPACE code point,
    let mut flat = Vec::with_capacity(text.len());
    for &unit in text {
        if is_whitespace(unit) {
            if flat.last() != Some(&u16::from(b' ')) {
                flat.push(u16::from(b' '));
            }
            continue;
        }
        flat.push(unit);
    }
    // ...and then remove any leading and trailing ASCII whitespace from that string.
    let start = flat.iter().position(|&unit| !is_whitespace(unit)).unwrap_or(flat.len());
    let end = flat
        .iter()
        .rposition(|&unit| !is_whitespace(unit))
        .map_or(start, |end| end + 1);
    ak::Utf16String::from_utf16(&flat[start..end])
}

/// The accessible name of the node, as the raw word of a reference to a string that passes to the caller. C++ passes
/// the context of the computation, which the hooks read, and where given, `used_title` learns whether the title of the
/// node supplied its name.
/// https://www.w3.org/TR/accname-1.2/#mapping_additional_nd_name
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_accessible_name(
    node: &NodeCell,
    context: *const c_void,
    should_compute_role: bool,
    used_title: Option<&mut bool>,
) -> usize {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    let mut computation = Computation {
        main_thread: &mut main_thread,
        context,
        visited_nodes: HashSet::new(),
    };
    let should_compute_role = if should_compute_role {
        ShouldComputeRole::Yes
    } else {
        ShouldComputeRole::No
    };
    // User agents MUST compute an accessible name using the rules outlined below in the section titled Accessible Name and Description Computation.
    let mut name_used_title = false;
    let name = computation.name_or_description(node, IsDescendant::No, should_compute_role, Some(&mut name_used_title));
    if let Some(used_title) = used_title {
        *used_title = name_used_title;
    }
    to_flat_string(&name).into_raw()
}

/// The accessible description of the node, as the raw word of a reference to a string that passes to the caller. C++
/// passes the context of the computation, which the hooks read, and whether the title of the node supplied its name.
/// https://www.w3.org/TR/accname-1.2/#mapping_additional_nd_description
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_accessible_description(
    node: &NodeCell,
    context: *const c_void,
    name_used_title: bool,
) -> usize {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    // If aria-describedby is present, user agents MUST compute the accessible description by concatenating the text alternatives for elements referenced by an aria-describedby attribute on the current element.
    // The text alternatives for the referenced elements are computed using a number of methods, outlined below in the section titled Accessible Name and Description Computation.
    if !node.is_element() {
        return ak::Utf16String::default().into_raw();
    }

    let mut computation = Computation {
        main_thread: &mut main_thread,
        context,
        visited_nodes: HashSet::new(),
    };
    // SAFETY: The call is made on the main thread.
    let builder = unsafe {
        with_rooted_node_list(|described_by_elements| {
            hooks::accessible_name_elements(
                computation.main_thread,
                node,
                AccessibleNameElements::DescribedBy,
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
                let description = computation.name_or_description(
                    described_by_elements.get(index),
                    IsDescendant::Yes,
                    ShouldComputeRole::Yes,
                    None,
                );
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
        return to_flat_string(&builder).into_raw();
    }

    if let Some(description) = computation.step(node, AccessibleNameStep::AriaDescription) {
        return to_flat_string(&to_vec(&description)).into_raw();
    }
    // https://www.w3.org/TR/html-aam-1.0/#accdesc-computation
    // 3. Otherwise, use the flat string of the title attribute if it was not used as the accessible name for the element.
    if !name_used_title
        && node.class_id() == NodeClassId::HTMLButtonElement
        && let Some(title) = computation.attribute_value(node, "title")
    {
        return to_flat_string(&title).into_raw();
    }
    ak::Utf16String::default().into_raw()
}
