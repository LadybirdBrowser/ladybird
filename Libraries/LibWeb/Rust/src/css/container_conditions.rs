/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_string::CssString;
use crate::css::parser::query_parser::{
    CONTAINER_QUERY_REQUIRES_BLOCK_SIZE, CONTAINER_QUERY_REQUIRES_HEIGHT, CONTAINER_QUERY_REQUIRES_INLINE_SIZE,
    CONTAINER_QUERY_REQUIRES_SCROLL_STATE, CONTAINER_QUERY_REQUIRES_WIDTH, FfiQueryHandle,
};
use std::sync::Arc;

pub(crate) struct ContainerConditionData {
    pub name: Option<CssString>,
    pub query: Option<Arc<FfiQueryHandle>>,
}

// Names remain independent of the document's atom table, including when a
// parsed stylesheet is shared between documents or published by a worker.
pub struct ContainerConditionsData {
    pub(crate) conditions: Box<[ContainerConditionData]>,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ContainerConditionsData>();
};

#[unsafe(no_mangle)]
pub extern "C" fn rust_container_conditions_contains_size_feature(conditions: &ContainerConditionsData) -> bool {
    conditions.contains_size_feature()
}

impl ContainerConditionsData {
    // A scroll-state feature is answered from the container's post-layout snapshot, so a style that
    // asks one depends on its container the same way a size feature makes it.
    pub(crate) fn contains_size_feature(&self) -> bool {
        self.conditions.iter().any(|condition| {
            condition.query.as_ref().is_some_and(|query| {
                let requirements = query.container_requirements();
                requirements
                    & (CONTAINER_QUERY_REQUIRES_WIDTH
                        | CONTAINER_QUERY_REQUIRES_HEIGHT
                        | CONTAINER_QUERY_REQUIRES_INLINE_SIZE
                        | CONTAINER_QUERY_REQUIRES_BLOCK_SIZE
                        | CONTAINER_QUERY_REQUIRES_SCROLL_STATE)
                    != 0
            })
        })
    }
}
