/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The part names an element is exposed under, and the hosts each of them reaches.

use std::cell::RefCell;

use ak::Utf16StringUnits;
use libwebcommon_rust::infra::character_types::is_ascii_whitespace;

use super::departure_walk::next_shadow_including;
use super::host_atoms;
use super::index::StyleAtomID;
use super::tree::StyleNodeID;
use crate::dom::attributes;
use crate::dom::element_core::ELEMENT_INITIAL_STYLE_FEATURES_PENDING;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::rare_extras::{ensure_rare_extras, rare_extras};
use crate::dom::strings::{BorrowedString, units_equal, units_equal_ascii, units_slice};
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The part names of an element, see [`update_part_names`].
#[derive(Default)]
pub(crate) struct PartNamesField(RefCell<Box<[ak::Utf16FlyString]>>);

/// Calls `callback` with the element's part names, as [`update_part_names`] last parsed them.
pub(crate) fn with_part_names<R>(element: NodeRef, callback: impl FnOnce(&[ak::Utf16FlyString]) -> R) -> R {
    match rare_extras(element).and_then(|extras| extras.rarer()) {
        Some(rarer) => callback(&rarer.part_names.0.borrow()),
        None => callback(&[]),
    }
}

fn code_unit_at(units: Utf16StringUnits<'_>, index: usize) -> u16 {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => u16::from(units[index]),
        Utf16StringUnits::Utf16(units) => units[index],
    }
}

fn fly_string_of(units: Utf16StringUnits<'_>) -> ak::Utf16FlyString {
    match units {
        Utf16StringUnits::Ascii(units) => {
            ak::Utf16FlyString::from_utf8(std::str::from_utf8(units).expect("the units are ASCII"))
        }
        Utf16StringUnits::Latin1(units) => {
            ak::Utf16FlyString::from_utf16(&units.iter().map(|&unit| u16::from(unit)).collect::<Vec<_>>())
        }
        Utf16StringUnits::Utf16(units) => ak::Utf16FlyString::from_utf16(units),
    }
}

/// Parses the element's part names from `value`, the new value of its `part` attribute in no namespace: its tokens,
/// each once.
pub(crate) fn update_part_names(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    value: Option<Utf16StringUnits<'_>>,
) {
    if let Some(rarer) = rare_extras(element).and_then(|extras| extras.rarer()) {
        *rarer.part_names.0.borrow_mut() = Box::new([]);
    }
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return;
    };
    let mut parts: Vec<ak::Utf16FlyString> = Vec::new();
    let length = value.len();
    let mut start = 0;
    for i in 0..=length {
        if i != length && !is_ascii_whitespace(u32::from(code_unit_at(value, i))) {
            continue;
        }
        if i > start {
            let part = units_slice(value, start, i);
            if !parts.iter().any(|existing| units_equal(existing.as_units(), part)) {
                parts.push(fly_string_of(part));
            }
        }
        start = i + 1;
    }
    *ensure_rare_extras(main_thread, element)
        .ensure_rarer()
        .part_names
        .0
        .borrow_mut() = parts.into_boxed_slice();
}

fn trim_ascii_whitespace(units: Utf16StringUnits<'_>) -> Utf16StringUnits<'_> {
    let is_space = |index: usize| matches!(code_unit_at(units, index), 0x20 | 0x0A | 0x09 | 0x0B | 0x0C | 0x0D);
    let length = units.len();
    let start = (0..length).find(|&index| !is_space(index)).unwrap_or(length);
    let end = (start..length)
        .rev()
        .find(|&index| !is_space(index))
        .map_or(start, |end| end + 1);
    units_slice(units, start, end)
}

/// Splits `units` at each `separator`.
fn split_units(units: Utf16StringUnits<'_>, separator: u8) -> impl Iterator<Item = Utf16StringUnits<'_>> {
    let length = units.len();
    let mut start = 0;
    (0..=length).filter_map(move |i| {
        if i != length && code_unit_at(units, i) != u16::from(separator) {
            return None;
        }
        let piece = units_slice(units, start, i);
        start = i + 1;
        Some(piece)
    })
}

/// https://drafts.csswg.org/css-shadow-1/#exportparts
/// The `exportparts` attribute of `host` as a list of (inner name, outer name) pairs.
fn for_each_exported_part(
    main_thread: &mut MainThread<'_>,
    host: NodeRef,
    mut callback: impl FnMut(Utf16StringUnits<'_>, Utf16StringUnits<'_>),
) {
    let exportparts = ak::Utf16FlyString::from_utf8("exportparts");
    let Some(index) = attributes::get_an_attribute_by_name(main_thread, host, BorrowedString::of(&exportparts)) else {
        return;
    };
    let core = host.element_core().expect("the node is an element");
    let value = core.attributes()[index].value().units();
    for mapping in split_units(value, b',') {
        let trimmed = trim_ascii_whitespace(mapping);
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = split_units(trimmed, b':');
        match (parts.next(), parts.next(), parts.next()) {
            (Some(name), None, _) => {
                let name = trim_ascii_whitespace(name);
                callback(name, name);
            }
            (Some(inner), Some(outer), None) => callback(trim_ascii_whitespace(inner), trim_ascii_whitespace(outer)),
            _ => {}
        }
    }
}

/// Walk the chain of hosts outwards, carrying the names the element is addressable by at each level.
///
/// A part name reaches the scope enclosing the element's own shadow root. Each host along the way forwards the names it
/// chose to, under the names it chose, so the walk ends at the first host that forwards none of them. It answers both
/// halves of what a `::part()` rule needs: every name the element answers to paired with the host it reaches at its
/// level, and how far out the last of them reaches.
fn collect_part_exposure(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    mut names: Vec<ak::Utf16FlyString>,
    pairs: &mut Vec<(ak::Utf16FlyString, Option<StyleNodeID>)>,
) -> Option<StyleNodeID> {
    let mut exposing_host = None;
    let mut root = Some(element.root()).filter(|root| root.is_shadow_root());
    while let Some(shadow_root) = root
        && !names.is_empty()
    {
        let Some(host) = shadow_root.host() else {
            break;
        };
        exposing_host = host.style_node_id();
        for name in &names {
            pairs.push((name.clone(), exposing_host));
        }
        let mut forwarded: Vec<ak::Utf16FlyString> = Vec::new();
        for_each_exported_part(main_thread, host, |inner, outer| {
            if !names.iter().any(|name| units_equal(name.as_units(), inner)) {
                return;
            }
            if !forwarded.iter().any(|name| units_equal(name.as_units(), outer)) {
                forwarded.push(fly_string_of(outer));
            }
        });
        names = forwarded;
        root = Some(host.root()).filter(|root| root.is_shadow_root());
    }
    exposing_host
}

/// Publishes the names `element` is exposed under as a part, where its initial features are published.
pub(super) fn record_element_parts_changed(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if !element.is_connected() {
        return;
    }
    let Some(host) = element.document_core().style_engine_host() else {
        return;
    };
    let Some(node) = element.style_node_id() else {
        return;
    };
    if element.element_core().expect("the node is an element").flags() & ELEMENT_INITIAL_STYLE_FEATURES_PENDING != 0 {
        return;
    }

    // A rule naming a forwarded part names the element under the forwarded name, so the names it is exposed under are
    // what it is published as, and the reach alongside them, because a host usually forwards a name under the one it
    // already had, which moves no name at all.
    let names = with_part_names(element, <[ak::Utf16FlyString]>::to_vec);
    let mut pairs = Vec::new();
    let exposing_host = collect_part_exposure(main_thread, element, names, &mut pairs);
    let pairs: Vec<(StyleAtomID, StyleNodeID)> = pairs
        .iter()
        .filter_map(|(name, part_host)| {
            // SAFETY: The name is live for the call.
            let atom = unsafe { host_atoms::intern(host, name.raw_identity()) };
            part_host.map(|part_host| (atom, part_host))
        })
        .collect();
    let memo = host.engine_memo();
    memo.projection.borrow_mut().writes().set_element_parts(node, &pairs);
    memo.projection
        .borrow_mut()
        .writes()
        .set_element_part_exposure(node, StyleAtomID(exposing_host.map_or(0, StyleNodeID::raw)));
}

/// Republishes the parts of `root` and of each of its shadow-including descendants.
pub(super) fn record_parts_of_subtree_changed(main_thread: &mut MainThread<'_>, root: NodeRef) {
    let mut next = Some(root);
    while let Some(node) = next {
        next = next_shadow_including(node, root);
        if node.is_element() {
            record_element_parts_changed(main_thread, node);
        }
    }
}

/// The part names of `element`, as the `count` fly strings at the returned address, which stay there until its `part`
/// attribute next changes.
///
/// # Safety
///
/// `element` must be a live element, on its document's thread, and the caller must not read the names after its `part`
/// attribute changes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_element_part_names(element: &NodeCell, count: &mut usize) -> *const usize {
    // SAFETY: Guaranteed by the caller.
    let (_main_thread, element) = unsafe { main_thread_and_node(element) };
    with_part_names(element, |names| {
        *count = names.len();
        names.as_ptr().cast()
    })
}

/// Parses the part names of `element` and publishes the names it is exposed under as a part, as its `part` attribute
/// changed.
///
/// # Safety
///
/// `element` must be a live element, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_record_element_parts_changed(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    let core = element.element_core().expect("the node is an element");
    let value = core.attributes().iter().find_map(|attribute| {
        let name = attribute.name();
        (name.namespace().is_none() && units_equal_ascii(name.local_name().units(), "part"))
            .then(|| attribute.value().units())
    });
    update_part_names(&mut main_thread, element, value);
    record_element_parts_changed(&mut main_thread, element);
}

/// What an `exportparts` change moves is how far out of the tree each part reaches, which is a fact about the elements
/// exposing parts rather than about the host. Nested hosts forward outwards in turn, so the whole hosted tree is walked
/// and each of them republishes its own reach.
///
/// # Safety
///
/// `element` must be a live element, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_record_exportparts_changed(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    let Some(shadow_root) = element.shadow_root() else {
        return;
    };
    let mut next = next_shadow_including(shadow_root, shadow_root);
    while let Some(node) = next {
        next = next_shadow_including(node, shadow_root);
        if !node.is_element() {
            continue;
        }
        if !with_part_names(node, <[ak::Utf16FlyString]>::is_empty) {
            record_element_parts_changed(&mut main_thread, node);
        }
    }
}
