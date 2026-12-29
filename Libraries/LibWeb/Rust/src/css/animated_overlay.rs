/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The animated overlay: the per-longhand animated values sampled onto a
//! style, held as shared style value data with the inheritance and
//! transition flags the overlay read rule needs.
//!
//! The C++ `AnimatedProperties` object owns exactly one overlay. Animation evaluation
//! writes sampled values here directly. The overlay read rule - important base
//! values override animated but not transitioned properties - is implemented
//! once here, in [`overlay_wins`], and consumed through the per-longhand
//! effective-value queries on both the overlay itself and the computed
//! longhand table.

use crate::css::ffi_support::OwnedBox;
use std::sync::Arc;

use crate::css::style_value::{RetainedStyleValueData, StyleValueData};

#[derive(Default)]
pub struct AnimatedOverlay {
    entries: Vec<AnimatedOverlayEntry>,
    /// Properties to treat as included in will-change due to animations, separate from sampled CSS values.
    pub(crate) implicit_will_change: Vec<u16>,
    pub(crate) animation_preparation: Option<Arc<crate::css::animation::PreparedAnimationBatch>>,
    /// The keyframe values the last sample substituted against the element, which the next reuses while what they
    /// read stands.
    pub(crate) keyframe_conversions: Option<Arc<crate::css::animation::KeyframeConversions>>,
}

impl Clone for AnimatedOverlay {
    fn clone(&self) -> Self {
        let entries = self.entries.clone();
        Self {
            entries,
            implicit_will_change: self.implicit_will_change.clone(),
            animation_preparation: self.animation_preparation.clone(),
            keyframe_conversions: self.keyframe_conversions.clone(),
        }
    }
}

/// The animated value of one longhand.
#[derive(Clone)]
pub struct AnimatedOverlayEntry {
    pub property: u16,
    pub value: RetainedStyleValueData,
    pub inherited: bool,
    pub result_of_transition: bool,
    /// The entry holds the post-compute adjustment of a value the overlay does not animate, made
    /// over the base value against the values it does animate. It wins over an important
    /// declaration, as the base's own adjusted value does.
    pub post_compute_adjustment: bool,
    /// The entry holds a value the overlay does not animate, computed again against the font it does animate. It wins
    /// over an important declaration, as it is that declaration's own value.
    pub follows_animated_font: bool,
}

impl AnimatedOverlay {
    pub(crate) fn clone_inherited(&self) -> Self {
        let entries = self.entries.iter().filter(|entry| entry.inherited).cloned().collect();
        Self {
            entries,
            implicit_will_change: Vec::new(),
            animation_preparation: self.animation_preparation.clone(),
            keyframe_conversions: self.keyframe_conversions.clone(),
        }
    }

    pub(crate) fn entries(&self) -> &[AnimatedOverlayEntry] {
        &self.entries
    }

    /// Whether the overlay shows the very values `other` shows, by the identity of each value.
    pub(crate) fn shows_same_values_as(&self, other: &Self) -> bool {
        self.implicit_will_change == other.implicit_will_change
            && self.entries.len() == other.entries.len()
            && self.entries.iter().zip(&other.entries).all(|(entry, other)| {
                entry.property == other.property
                    && entry.value.pointer() == other.value.pointer()
                    && entry.inherited == other.inherited
                    && entry.result_of_transition == other.result_of_transition
                    && entry.post_compute_adjustment == other.post_compute_adjustment
                    && entry.follows_animated_font == other.follows_animated_font
            })
    }

    /// A hash of what the overlay animates, which overlays holding the same values hash alike, in whatever order they
    /// hold them.
    pub(crate) fn content_hash(&self) -> u64 {
        use std::hash::Hasher;
        self.entries.iter().fold(0, |hash: u64, entry| {
            let mut hasher = crate::css::style::fast_hash::fast_hasher();
            hasher.write_u16(entry.property);
            hasher.write_u64(crate::css::style_value::style_value_content_hash(
                entry.value.optional_data(),
            ));
            hash.wrapping_add(hasher.finish())
        })
    }

    pub(crate) fn get(&self, property: u16) -> Option<&AnimatedOverlayEntry> {
        self.entries.iter().find(|entry| entry.property == property)
    }

    pub(crate) fn holds_values_of_transitions(&self) -> bool {
        self.entries.iter().any(|entry| entry.result_of_transition)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.implicit_will_change.is_empty()
    }

    pub(crate) fn set_owned(
        &mut self,
        property: u16,
        value: RetainedStyleValueData,
        inherited: bool,
        result_of_transition: bool,
    ) {
        self.set_entry(AnimatedOverlayEntry {
            property,
            value,
            inherited,
            result_of_transition,
            post_compute_adjustment: false,
            follows_animated_font: false,
        });
    }

    /// Stores the post-compute adjustment of a value the overlay does not animate.
    pub(crate) fn set_adjusted(&mut self, property: u16, value: RetainedStyleValueData) {
        self.set_entry(AnimatedOverlayEntry {
            property,
            value,
            inherited: false,
            result_of_transition: false,
            post_compute_adjustment: true,
            follows_animated_font: false,
        });
    }

    /// Stores a value the overlay does not animate, computed against the font it does animate, which a transition set
    /// where `result_of_transition`.
    pub(crate) fn set_following_animated_font(
        &mut self,
        property: u16,
        value: RetainedStyleValueData,
        result_of_transition: bool,
    ) {
        self.set_entry(AnimatedOverlayEntry {
            property,
            value,
            inherited: false,
            result_of_transition,
            post_compute_adjustment: false,
            follows_animated_font: true,
        });
    }

    /// Drops the values computed against the font the overlay animated.
    pub(crate) fn remove_values_following_animated_font(&mut self) {
        self.entries.retain(|entry| !entry.follows_animated_font);
    }

    /// Drops the value an animation of `property` left, where the overlay holds one of its own.
    pub(crate) fn remove_animated(&mut self, property: u16) {
        self.entries
            .retain(|entry| entry.property != property || entry.inherited || entry.post_compute_adjustment);
    }

    fn set_entry(&mut self, entry: AnimatedOverlayEntry) {
        let property = entry.property;
        match self.entries.iter_mut().find(|entry| entry.property == property) {
            Some(existing) => *existing = entry,
            None => self.entries.push(entry),
        }
    }
}

/// The single implementation of the overlay read rule: important base values
/// override animated but not transitioned or adjusted properties, nor those that follow an animated font.
pub(crate) fn overlay_wins(entry: &AnimatedOverlayEntry, base_value_is_important: bool) -> bool {
    entry.result_of_transition
        || entry.post_compute_adjustment
        || entry.follows_animated_font
        || !base_value_is_important
}

/// Returns a new overlay holding retained copies of `overlay`'s entries.
#[unsafe(no_mangle)]
pub extern "C" fn rust_animated_overlay_clone(overlay: &AnimatedOverlay) -> *mut AnimatedOverlay {
    Box::into_raw(Box::new(overlay.clone()))
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_animated_overlay_free(overlay: OwnedBox<AnimatedOverlay>) {
    drop(overlay);
}

/// The overlay's effective value for a longhand under the overlay read rule,
/// or null when the overlay holds no entry or the important base value wins.
#[unsafe(no_mangle)]
pub extern "C" fn rust_animated_overlay_effective_value(
    overlay: &AnimatedOverlay,
    property: u16,
    base_value_is_important: bool,
) -> *const StyleValueData {
    overlay
        .get(property)
        .filter(|entry| overlay_wins(entry, base_value_is_important))
        .map_or(std::ptr::null(), |entry| entry.value.pointer())
}

/// Whether the values of `overlay`'s animations may have substituted against the element's custom properties: they did,
/// or `overlay` keeps no preparation that says otherwise.
pub(crate) fn animated_overlay_may_read_custom_properties(overlay: &AnimatedOverlay) -> bool {
    overlay
        .animation_preparation
        .as_ref()
        .is_none_or(|preparation| preparation.reads_custom_properties())
}

/// Whether an animation in `overlay`, rather than a transition, sets `property` over the style `record`.
pub(crate) fn animated_overlay_animates_over_record(
    overlay: &AnimatedOverlay,
    record: &crate::css::style::pipeline::Record,
    property: u16,
) -> bool {
    overlay.get(property).is_some_and(|entry| {
        !entry.result_of_transition
            && !entry.post_compute_adjustment
            && !entry.follows_animated_font
            && overlay_wins(
                entry,
                crate::css::style::ViewLonghands::of_record(record).is_important(property),
            )
    })
}
