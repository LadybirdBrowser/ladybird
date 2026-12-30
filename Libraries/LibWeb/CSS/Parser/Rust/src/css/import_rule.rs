/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_string::CssString;
use crate::css::parser::query_parser::FfiQueryHandle;
use crate::css::scope_selectors::ScopeSelectors;
use crate::css::style_value_arc::StyleValueArc;
use std::sync::Arc;

pub struct ImportRuleData {
    pub url: StyleValueArc,
    pub layer: Option<CssString>,
    pub supports: Option<Arc<FfiQueryHandle>>,
    pub scope: Option<Arc<ScopeSelectors>>,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ImportRuleData>();
};
