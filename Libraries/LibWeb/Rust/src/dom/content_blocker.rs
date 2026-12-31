/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the content blocker does to a document: the style sheet that hides elements, and the classes and attributes
//! that its rules remove from elements. LibFetch has the rules.

use std::cell::RefCell;
use std::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};

use super::document::is_active;
use super::element::set_class;
use super::node_core::DocumentReadyState;
use super::node_ref::{NodeRef, RawNodeRef};
use super::rooted_nodes::with_rooted_nodes;
use super::selector_query;
use super::tree::shadow_including_inclusive_descendants;
use super::weak_node::{NodeTimer, Repeats};
use crate::css::style::non_author_sheets::user_style_changed;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::dom::entry_node::EntryNode;
use crate::editing::formatting::has_attribute;
use crate::fast_hash::FastSet;
use crate::html::event_loop::task::{TaskSource, queue_a_global_task};
use crate::html::html_element::remove_attribute;
use crate::stage::MayRunScript;
use crate::stage::script_calls;

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    fn web_content_blocker_has_cosmetic_rules() -> bool;
    /// Whether the page of `document` blocks content on the site of its top-level document.
    fn web_content_blocker_is_enabled_for_document(document: RawNodeRef) -> bool;
    /// The style sheet that hides what the rules for `url` name, given the classes and the IDs of the document, one per
    /// line. The caller takes over the reference to the raw string.
    fn web_content_blocker_cosmetic_style_sheet(
        url: ak::Span<'_, u8>,
        classes: ak::Span<'_, u8>,
        ids: ak::Span<'_, u8>,
    ) -> usize;
    /// Whether rules for any site hide elements with one of the classes or IDs, one per line, at `url`.
    fn web_content_blocker_has_generic_cosmetic_selectors(
        url: ak::Span<'_, u8>,
        classes: ak::Span<'_, u8>,
        ids: ak::Span<'_, u8>,
    ) -> bool;
    /// Calls `append` with `context` and each rule for `url` that removes classes or attributes: their names, separated
    /// by "|", a selector, whether the names are of attributes, and the `complete` and `stay` of [`RemovalRule`].
    fn web_content_blocker_for_each_removal_rule(
        url: ak::Span<'_, u8>,
        context: *mut c_void,
        append: extern "C" fn(*mut c_void, ak::Span<'_, u8>, ak::Span<'_, u8>, bool, bool, bool),
    );
}

script_calls! {
    /// Has the documents of the page of `document` make their user style sheets again, which updates their style first.
    fn web_page_user_style_changed(document: RawNodeRef);
}

#[derive(Default)]
pub(crate) struct ContentBlockerState {
    style_sheet: RefCell<Option<StyleSheet>>,
    removals: RefCell<Option<Removals>>,
}

struct StyleSheet {
    text: Utf16String,
    /// The classes and IDs that the text takes into account.
    checked_classes: FastSet<Utf16FlyString>,
    checked_ids: FastSet<Utf16FlyString>,
}

#[derive(Clone, PartialEq)]
struct RemovalRule {
    names: Vec<Utf16FlyString>,
    selector: Utf16String,
    /// Whether the names are of attributes, not of classes.
    attribute: bool,
    /// Whether the rule applies only once the document has loaded completely.
    complete: bool,
    /// Whether the rule also applies to later changes of the document.
    stay: bool,
}

struct Removals {
    /// Each rule, with whether it has not applied yet.
    rules: Vec<(RemovalRule, bool)>,
    timer: NodeTimer,
}

fn state(document: &NodeRef) -> &ContentBlockerState {
    &document.document_core().style().ensure().content_blocker
}

pub(crate) fn has_cosmetic_rules() -> bool {
    // SAFETY: The function takes nothing.
    unsafe { web_content_blocker_has_cosmetic_rules() }
}

fn is_enabled(document: NodeRef) -> bool {
    // SAFETY: The document is live.
    !document.document_core().is_decoded_svg() && unsafe { web_content_blocker_is_enabled_for_document(document) }
}

/// Adds `name` to `checked`, and to `lines` if it was not there yet.
fn check_name(name: Utf16FlyString, checked: &mut FastSet<Utf16FlyString>, lines: &mut String) {
    if name.is_empty() || checked.contains(&name) {
        return;
    }
    if let Some(line) = ak::Utf16View::from(name.as_units()).to_utf8_if_well_formed() {
        lines.push_str(&line);
        lines.push('\n');
    }
    checked.insert(name);
}

/// The style sheet of the content blocker for `document`, or an empty text.
pub(crate) fn style_sheet(document: NodeRef) -> Utf16String {
    let state = state(&document);
    if let Some(style_sheet) = &*state.style_sheet.borrow() {
        return style_sheet.text.clone();
    }

    let mut style_sheet = StyleSheet {
        text: Utf16String::default(),
        checked_classes: FastSet::default(),
        checked_ids: FastSet::default(),
    };
    if is_enabled(document) && has_cosmetic_rules() {
        let (mut classes, mut ids) = (String::new(), String::new());
        for node in shadow_including_inclusive_descendants(document) {
            let Some(element) = node.element_core() else {
                continue;
            };
            if let Some(id) = element.id() {
                check_name(id.to_fly_string(), &mut style_sheet.checked_ids, &mut ids);
            }
            for class in element.classes() {
                check_name(class.to_fly_string(), &mut style_sheet.checked_classes, &mut classes);
            }
        }
        let url = document.document_object().fallback_base_url();
        // SAFETY: The texts are lent for the call, and C++ passes the reference of the string on.
        style_sheet.text = unsafe {
            Utf16String::from_raw_owned(web_content_blocker_cosmetic_style_sheet(
                ak::Span::new(url.as_str().as_bytes()),
                ak::Span::new(classes.as_bytes()),
                ak::Span::new(ids.as_bytes()),
            ))
        };
    }
    let text = style_sheet.text.clone();
    *state.style_sheet.borrow_mut() = Some(style_sheet);
    text
}

/// Has the content blocker make the style sheet of `document` again as it is next needed.
pub(crate) fn forget_style_sheet(document: NodeRef) {
    drop(state(&document).style_sheet.take());
}

/// Whether `element` has a class or an ID that the style sheet of its document does not take into account, and that
/// rules for any site name.
fn style_sheet_lacks_rules_for(element: NodeRef) -> bool {
    let document = element.document();
    let core = element.element_core().expect("the node is an element");
    let mut style_sheet = state(&document).style_sheet.borrow_mut();
    let Some(style_sheet) = &mut *style_sheet else {
        return false;
    };
    // OPTIMIZATION: Most names have been checked already, which is cheaper to tell than whether content blocking is
    //               enabled, so the policy is asked only once a name turns out to be new.
    let is_new = |name: &Utf16FlyString, checked: &FastSet<Utf16FlyString>| !name.is_empty() && !checked.contains(name);
    let id = core.id().map(|id| id.to_fly_string());
    let has_new_name = id.as_ref().is_some_and(|id| is_new(id, &style_sheet.checked_ids))
        || (core.classes().iter()).any(|class| is_new(&class.to_fly_string(), &style_sheet.checked_classes));
    if !has_new_name || !is_enabled(document) {
        return false;
    }

    let (mut classes, mut ids) = (String::new(), String::new());
    if let Some(id) = id {
        check_name(id, &mut style_sheet.checked_ids, &mut ids);
    }
    for class in core.classes() {
        check_name(class.to_fly_string(), &mut style_sheet.checked_classes, &mut classes);
    }
    let url = document.document_object().fallback_base_url();
    // SAFETY: The texts are lent for the call.
    unsafe {
        web_content_blocker_has_generic_cosmetic_selectors(
            ak::Span::new(url.as_str().as_bytes()),
            ak::Span::new(classes.as_bytes()),
            ak::Span::new(ids.as_bytes()),
        )
    }
}

/// Takes in that `element` was inserted, or that its ID or its classes changed.
pub(super) fn element_was_named(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    if element.is_connected() && has_cosmetic_rules() && style_sheet_lacks_rules_for(element) {
        // SAFETY: The document is live.
        unsafe { web_page_user_style_changed(main_thread, element.document()) };
    }
}

fn removal_rules(document: NodeRef) -> Vec<RemovalRule> {
    extern "C" fn append(
        rules: *mut c_void,
        names: ak::Span<'_, u8>,
        selector: ak::Span<'_, u8>,
        attribute: bool,
        complete: bool,
        stay: bool,
    ) {
        let names = String::from_utf8_lossy(names.as_slice());
        // SAFETY: The context is the list below, for the duration of the call.
        unsafe { &mut *rules.cast::<Vec<RemovalRule>>() }.push(RemovalRule {
            names: names.split('|').map(Utf16FlyString::from_utf8).collect(),
            selector: Utf16String::from_utf8(&String::from_utf8_lossy(selector.as_slice())),
            attribute,
            complete,
            stay,
        });
    }
    let url = document.document_object().fallback_base_url();
    let url = ak::Span::new(url.as_str().as_bytes());
    let mut rules = Vec::new();
    // SAFETY: The list outlives the call.
    unsafe { web_content_blocker_for_each_removal_rule(url, (&raw mut rules).cast(), append) };
    rules
}

/// Takes in that the rules that remove classes and attributes from `document` may be others now.
pub(crate) fn refresh_removals(document: NodeRef) {
    let core = document.document_core();
    if core.is_decoded_svg() {
        return;
    }
    let has_removals = (core.style().get()).is_some_and(|style| style.content_blocker.removals.borrow().is_some());
    if !has_removals && !has_cosmetic_rules() {
        return;
    }

    let mut rules = Vec::new();
    if core.readiness() != DocumentReadyState::Loading && is_active(document) && is_enabled(document) {
        rules = removal_rules(document);
    }
    let mut removals = state(&document).removals.borrow_mut();
    if rules.is_empty() {
        core.observes_removals.set(false);
        *removals = None;
        return;
    }
    let previous_rules = removals.as_ref().map_or(&[][..], |removals| &removals.rules);
    if previous_rules.iter().map(|(rule, _)| rule).eq(&rules) {
        return;
    }

    let rules: Vec<_> = (rules.into_iter())
        .map(|rule| {
            let has_applied = previous_rules.contains(&(rule.clone(), false));
            (rule, !has_applied)
        })
        .collect();
    core.observes_removals
        .set(rules.iter().any(|(rule, is_pending)| rule.stay && !is_pending));
    let timer = NodeTimer::new(document, 40, Repeats::No, |main_thread, document| {
        // Script can be on the stack here, waiting for a synchronous request.
        queue_a_global_task(main_thread, document, TaskSource::DOMManipulation, apply_removals);
    });
    timer.timer.start();
    *removals = Some(Removals { rules, timer });
}

/// Takes in that a node was inserted into the document of `changed_node`, or that an attribute changed.
pub(super) fn queue_removals_if_observed(changed_node: NodeRef) {
    let document = changed_node.document();
    if document.document_core().observes_removals.get()
        && changed_node.is_connected()
        && let Some(removals) = &*state(&document).removals.borrow()
        && !removals.timer.timer.is_active()
    {
        removals.timer.timer.start();
    }
}

fn has_class(element: NodeRef, class: &Utf16FlyString) -> bool {
    (element.element_core()).is_some_and(|core| {
        core.classes()
            .iter()
            .any(|name| name.raw_identity() == class.raw_identity())
    })
}

/// Removes what the rules of `document` name.
/// NB: Can run script.
pub(crate) fn apply_removals(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    let core = document.document_core();
    let Some(style) = core.style().get() else {
        return;
    };
    if !is_active(document) {
        return;
    }
    let removals = &style.content_blocker.removals;

    // Removing an attribute can run script, which can replace the rules and change the tree. So, the loops below work
    // on copies of both.
    let mut rules = Vec::new();
    if let Some(removals) = &mut *removals.borrow_mut() {
        removals.timer.timer.stop();
        for (rule, is_pending) in &mut removals.rules {
            if rule.complete && core.readiness() != DocumentReadyState::Complete {
                continue;
            }
            if rule.stay {
                core.observes_removals.set(true);
            }
            if std::mem::take(is_pending) || rule.stay {
                rules.push(rule.clone());
            }
        }
    }

    let still_applies = |rule: &RemovalRule| {
        is_active(document)
            && (removals.borrow().as_ref())
                .is_some_and(|removals| removals.rules.iter().any(|(other, _)| other == rule))
    };
    for rule in &rules {
        if !still_applies(rule) {
            continue;
        }
        with_rooted_nodes(main_thread, |main_thread, elements| {
            for node in document.descendants() {
                if node.element_core().is_some()
                    && rule.names.iter().any(|name| match rule.attribute {
                        true => has_attribute(main_thread, node, name),
                        false => has_class(node, name),
                    })
                    && (rule.selector.is_empty()
                        || selector_query::matches(main_thread, node, &rule.selector).unwrap_or(false))
                {
                    elements.push(node);
                }
            }
            for index in 0..elements.len() {
                let element = elements.get(index);
                for name in &rule.names {
                    if !still_applies(rule) || !element.is_connected() || element.document() != document {
                        break;
                    }
                    core.changed_by_content_blocker.set(true);
                    if rule.attribute {
                        remove_attribute(main_thread, element, name);
                    } else {
                        set_class(main_thread, element, name, false);
                    }
                }
            }
        });
    }
}

/// Takes in that the user style of the page of `document` changed, or with `rules_changed`, the rules of the content
/// blocker or where they apply.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_user_style_changed(document: EntryNode<'_>, rules_changed: bool) {
    let (mut main_thread, document) = document.enter_to_run_script();
    flush_deferred_style_change_event(&mut main_thread, document);
    forget_style_sheet(document);
    if rules_changed {
        refresh_removals(document);
    }
    user_style_changed(&mut main_thread, document);
}

#[cfg(test)]
mod ffi_test_stubs {
    #[unsafe(no_mangle)]
    extern "C" fn web_content_blocker_has_cosmetic_rules() -> bool {
        false
    }
}
