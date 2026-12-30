/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::selector::PseudoClassType;

// An element or document state fact.
//
// States are semantic facts rather than bespoke invalidation entry points, so a transition
// publishes an old and a new value and only operators depending on that state receive it.
//
// Every boolean pseudo-class the parser can produce has an entry here. That exhaustiveness is the
// point: a pseudo-class with no fact would compile to something the engine cannot route, and a
// selector that cannot be routed cannot be invalidated. Facts whose value is a parameter rather
// than a boolean - `:dir()`, `:lang()`, `:state()`, `:heading()` - are operators instead, because
// a bitset cannot carry their argument.
include!(concat!(env!("OUT_DIR"), "/style_state_fact_generated.rs"));

impl StateFact {
    /// Whether the elements in this state are enumerated by a feature posting.
    ///
    /// A state a user interaction puts an element in holds on a handful of elements at a time: the
    /// focused element and the ancestors focus is within, the hovered chain, the activated chain,
    /// the top layer. A subject compound carrying nothing but such a state names its subjects as
    /// well as an ID does, so a change elsewhere in the selector reaches those subjects rather than
    /// every element its combinators could lead to. A state an element's nature decides, such as
    /// being a link or enabled, holds on most of a document and is left to the compound's names.
    #[must_use]
    pub fn has_selector_posting(self) -> bool {
        matches!(
            self,
            Self::Active
                | Self::ActiveViewTransition
                | Self::Focus
                | Self::FocusVisible
                | Self::FocusWithin
                | Self::Fullscreen
                | Self::Hover
                | Self::Modal
                | Self::PictureInPicture
                | Self::PopoverOpen
                | Self::Target
        )
    }
}

// The pseudo-classes StyleEngine models as boolean element state facts.
//
// Returning `None` means the pseudo-class is an operator instead, not that it lacks a state fact.
include!(concat!(env!("OUT_DIR"), "/style_state_fact_compiler_generated.rs"));

// An element or document state fact. Values mirror `StateFact` one for one, so the boundary can
// publish every boolean pseudo-class the parser can produce.
include!(concat!(env!("OUT_DIR"), "/ffi_state_fact_generated.rs"));
