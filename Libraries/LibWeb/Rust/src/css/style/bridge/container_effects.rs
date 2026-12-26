/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::css::style::container_queries::ContainerVerdict;

/// What a container condition the engine evaluated read of a container or its subject, which the
/// main thread records as it installs the subject's style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ContainerEffectKind {
    /// The node is a container a size or scroll-state query asks about.
    SizeContainerUsage,
    /// The node is a container a style query asks about.
    StyleContainerUsage,
    /// The node is a scroll-state container a query asks about, whose state is snapshotted.
    ScrollStateContainerUsage,
    /// The node has no box yet, and the query is evaluated again after layout.
    NeedsEvaluationAfterLayout,
    /// The subject's style resolved a viewport-relative length in the query.
    SubjectViewportDependency,
    /// A container-relative length resolved against the node, which has no box yet, and is
    /// resolved again after layout, a partial relayout included.
    UnitsNeedEvaluationAfterLayout,
}

pub(crate) fn take_container_effects(
    host: &DocumentHost,
    read: &crate::render_state::BegunRead,
    node: StyleNodeID,
) -> std::sync::Arc<ContainerVerdict> {
    if !host.container_effects_may_be_held() {
        return std::sync::Arc::default();
    }
    with_engine(read, host, |engine| engine.take_container_effects_for_install(node)).unwrap_or_default()
}
