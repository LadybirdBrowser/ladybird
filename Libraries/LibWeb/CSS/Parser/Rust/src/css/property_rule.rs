/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_string::CssString;
use crate::css::parser::syntax::SyntaxNode;
use crate::css::style_value_arc::StyleValueArc;
use std::sync::Arc;

pub struct PropertyRuleData {
    pub name: CssString,
    pub syntax_source: CssString,
    pub syntax: Arc<SyntaxNode>,
    pub inherits: bool,
    pub initial_value: Option<StyleValueArc>,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<PropertyRuleData>();
};
