/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLMapElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/image-maps.html#htmlmapelement

use libweb_rust::dom::bindings::CollectionFilter;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{DomNode, kept_collection};
use crate::bindings::world::BrandedCallContext;

/// https://html.spec.whatwg.org/multipage/image-maps.html#dom-map-areas
pub(crate) fn areas(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    // The areas attribute must return an HTMLCollection rooted at the map element, whose filter matches only area
    // elements.
    Ok(kept_collection(this, cx, CollectionFilter::AreaElements))
}
