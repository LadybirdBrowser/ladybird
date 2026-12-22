/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_string::CssString;
use crate::css::parser::syntax::SyntaxNode;
use crate::css::style_value_arc::StyleValueArc;
use std::sync::Arc;

pub struct FunctionParameterData {
    pub name: ak::Utf16FlyString,
    pub syntax: Arc<SyntaxNode>,
    pub default_value: Option<StyleValueArc>,
}

pub struct FunctionSignature {
    pub name: CssString,
    pub parameters: Box<[FunctionParameterData]>,
    pub return_type: Arc<SyntaxNode>,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<FunctionSignature>();
};
