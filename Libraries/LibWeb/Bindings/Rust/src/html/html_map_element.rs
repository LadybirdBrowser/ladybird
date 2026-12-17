/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLMapElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/image-maps.html#htmlmapelement

use libweb_rust::dom::bindings::CollectionFilter;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::{DomNode, kept_collection};
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::dom::html_collection::HTMLCollection;

/// https://html.spec.whatwg.org/multipage/image-maps.html#dom-map-areas
pub(crate) fn areas(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLCollection>> {
    // The areas attribute must return an HTMLCollection rooted at the map element, whose filter matches only area
    // elements.
    Ok(kept_collection(this, cx, CollectionFilter::AreaElements))
}
