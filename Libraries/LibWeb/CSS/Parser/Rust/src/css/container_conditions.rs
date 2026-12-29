/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_string::CssString;
use crate::css::css_tokenizer::ParserTokenKind;
use crate::css::parser::component_value::{ComponentKind, ComponentValue};
use crate::css::parser::query_parser::{
    CONTAINER_QUERY_REQUIRES_BLOCK_SIZE, CONTAINER_QUERY_REQUIRES_HEIGHT, CONTAINER_QUERY_REQUIRES_INLINE_SIZE,
    CONTAINER_QUERY_REQUIRES_SCROLL_STATE, CONTAINER_QUERY_REQUIRES_WIDTH, FfiQueryHandle,
};
use std::sync::Arc;

pub struct ContainerConditionData {
    pub name: Option<CssString>,
    pub query: Option<Arc<FfiQueryHandle>>,
    /// The CONTAINER_QUERY_* bits of what the query asks of its container.
    pub requirements: u8,
}

impl ContainerConditionData {
    pub fn new(name: Option<CssString>, query: Option<Arc<FfiQueryHandle>>) -> Self {
        let requirements = query.as_ref().map_or(0, |query| query.container_requirements());
        Self {
            name,
            query,
            requirements,
        }
    }
}

// Names remain independent of the document's atom table, including when a
// parsed stylesheet is shared between documents or published by a worker.
pub struct ContainerConditionsData {
    pub conditions: Box<[ContainerConditionData]>,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ContainerConditionsData>();
};

impl ContainerConditionsData {
    // A scroll-state feature is answered from the container's post-layout snapshot, so a style that
    // asks one depends on its container the same way a size feature makes it.
    // NB: So does a style() feature value with a container-relative length, which resolves against the size of a
    //     container above the queried one.
    pub fn contains_size_feature(&self) -> bool {
        self.conditions.iter().any(|condition| {
            condition.query.as_ref().is_some_and(|query| {
                if condition.requirements
                    & (CONTAINER_QUERY_REQUIRES_WIDTH
                        | CONTAINER_QUERY_REQUIRES_HEIGHT
                        | CONTAINER_QUERY_REQUIRES_INLINE_SIZE
                        | CONTAINER_QUERY_REQUIRES_BLOCK_SIZE
                        | CONTAINER_QUERY_REQUIRES_SCROLL_STATE)
                    != 0
                {
                    return true;
                }
                let mut has_container_relative_length = false;
                query.for_each_style_feature_value(&mut |values| {
                    has_container_relative_length |= contains_container_relative_length(values);
                });
                has_container_relative_length
            })
        })
    }
}

/// Whether component values hold a dimension in a container-relative length unit, at any depth.
fn contains_container_relative_length(values: &[ComponentValue]) -> bool {
    const UNITS: [&str; 6] = ["cqw", "cqh", "cqi", "cqb", "cqmin", "cqmax"];
    values.iter().any(|value| match &value.kind {
        ComponentKind::Token(ParserTokenKind::Dimension { unit, .. }) => UNITS.iter().any(|name| {
            unit.len() == name.len()
                && unit
                    .iter()
                    .zip(name.bytes())
                    .all(|(&code_unit, byte)| code_unit < 0x80 && (code_unit as u8).eq_ignore_ascii_case(&byte))
        }),
        ComponentKind::Function { values, .. } | ComponentKind::SimpleBlock { values, .. } => {
            contains_container_relative_length(values)
        }
        ComponentKind::Token(_) => false,
    })
}
