/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLTableCellElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/tables.html#htmltablecellelement

use libweb_rust::dom::bindings::{self as dom_bindings, TableIndex};

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tdth-cellindex
pub(crate) fn cell_index(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    Ok(dom_bindings::table_index(cx, this.cell(), TableIndex::CellIndex))
}
