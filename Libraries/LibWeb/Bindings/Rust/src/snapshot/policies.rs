/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The policies of a page, which its document gets from the response that the browser keeps for it. The file never gives
//! a page a policy. It only says which ones the page had, so that none comes back with others.

use libjs_rust::api::Utf16View;
use libsnapshot_rust::{Refusal, Snapshot, Writer};
use libweb_rust::dom::node::NodeCell;

use crate::content_security_policy::blocking_algorithms::does_style_attribute_violate_a_policy;
use crate::content_security_policy::policy::for_each_policy_of_document;
use crate::dom::document::CppDocument;
use crate::dom::element::CppElement;

#[derive(PartialEq, Snapshot)]
pub(super) struct SavedPolicy {
    #[snapshot("text")]
    text: String,
    #[snapshot("is enforced")]
    is_enforced: bool,
}

pub(super) fn policies_of(document: &CppDocument) -> Vec<SavedPolicy> {
    let mut policies = Vec::new();
    for_each_policy_of_document(document, |policy| {
        policies.push(SavedPolicy {
            text: policy.pre_parsed_policy_string().to_owned(),
            is_enforced: policy.is_enforced(),
        });
    });
    policies
}

/// Refuses the page if it has a policy that the response doesn't say.
pub(super) fn refuse_policies_of_meta_elements(document: &CppDocument, writer: &mut Writer<'_>) {
    for_each_policy_of_document(document, |policy| {
        if policy.is_of_meta_element {
            writer.refuse("a Content Security Policy of a meta element");
        }
    });
}

/// Refuses the page if a policy would block or report the style attribute of `element` as the element joins its tree
/// again. The page has had that, and script can have changed the style since, which is not blocked.
pub(super) fn refuse_style_attribute_that_violates_a_policy(element: &NodeCell, writer: &mut Writer<'_>) {
    // SAFETY: The caller has a live element.
    let element = unsafe { CppElement::from_raw(core::ptr::from_ref(element).cast_mut().cast()) };
    let style = element.get_attribute_ns(None, &ak::fly_string!("style"));
    if style.is_some_and(|style| does_style_attribute_violate_a_policy(&element, Utf16View::of_string(&style))) {
        writer.refuse("a style attribute that violates a Content Security Policy");
    }
}

/// Refuses to load the page if the document that the navigation made for it has other policies.
pub(super) fn expect_policies(saved: &[SavedPolicy], document: &CppDocument) -> Result<(), Refusal> {
    match policies_of(document) == saved {
        true => Ok(()),
        false => Err(Refusal::new("the response gives the page other policies than it had")),
    }
}
