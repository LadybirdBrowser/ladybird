/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of DocumentFragment that are implemented in Rust,
//! https://dom.spec.whatwg.org/#interface-documentfragment

pub(crate) use super::document_or_shadow_root::{children, move_before, query_selector, query_selector_all};
pub(crate) use super::node::{
    append, child_element_count, first_element_child, get_element_by_id, last_element_child, prepend, replace_children,
};
