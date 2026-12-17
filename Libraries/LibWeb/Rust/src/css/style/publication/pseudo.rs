/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::css::style::element_host_facts::HostFactSet;

impl RetainedState {
    /// Remove backdrop and marker kinds from the candidate pseudo-element bitmask `kinds`
    /// when they cannot generate a box, regardless of their matching rules.
    /// `marker_is_live` includes any originating or pseudo-element list item the caller must consider.
    pub(super) fn filter_non_generating_pseudo_kinds(
        &self,
        node: StyleNodeID,
        mut kinds: u64,
        marker_is_live: bool,
    ) -> u64 {
        if !self.generates_backdrop(node) {
            kinds &= !(1 << pseudo_kind::BACKDROP);
        }
        if !marker_is_live {
            kinds &= !(1 << pseudo_kind::MARKER);
        }
        kinds
    }

    /// Whether `node` generates a ::backdrop box, as an element rendered in the top layer does.
    /// https://drafts.csswg.org/css-position-4/#backdrop
    /// NB: The element standing for the ::view-transition renders in the top layer, but stands for a pseudo-element,
    ///     which has no ::backdrop.
    pub(in crate::css::style) fn generates_backdrop(&self, node: StyleNodeID) -> bool {
        self.projection.adjustment_facts(node) & bridge::element_adjustment_fact::RENDERED_IN_TOP_LAYER != 0
            && self.projection.associated_pseudo_kind(node).is_none()
    }

    /// The pseudo-element an element stands for (the element a `::placeholder`, a slider part or a
    /// view transition pseudo-element is), whose style is that pseudo-element's, cascaded from the
    /// host's rules, and the host it stands for it on. The host publishes the kind with the
    /// element's facts, and the view transition name of a named view transition pseudo-element as
    /// the element arrives. An element in no shadow tree stands for nothing.
    pub(in crate::css::style) fn backed_host_pseudo_element(
        &self,
        node: StyleNodeID,
        host_facts: HostFactSet,
    ) -> Option<(pipeline::PseudoElementTarget, StyleNodeID)> {
        let kind = host_facts.associated_pseudo_kind()?;
        let name = match pseudo_kind::is_named_view_transition(kind) {
            true => self.view_transition_name(node),
            false => StyleAtomID::NONE,
        };
        Some((
            pipeline::PseudoElementTarget { kind, name },
            self.projection.shadow_host_of(node)?,
        ))
    }
}
