/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::css::custom_properties::{CustomPropertyEntry, CustomPropertyStore};
use crate::css::ffi_support::OwnedBox;
use crate::css::retained_fly_string::RetainedUtf16FlyString;
use crate::css::style::bridge::FfiStyleRecordView;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_OVERLAY_IDENTITY: AtomicU64 = AtomicU64::new(1);

/// The longhands whose animated values the box-type transformation and the element adjustments read.
const POST_COMPUTE_ADJUSTED_PROPERTIES: [u16; 8] = [
    property_id::DISPLAY,
    property_id::APPEARANCE,
    property_id::POSITION,
    property_id::FLOAT,
    property_id::LINE_HEIGHT,
    property_id::OVERFLOW_X,
    property_id::OVERFLOW_Y,
    property_id::TEXT_ALIGN,
];

fn animates_post_compute_adjusted_property(overlay: &AnimatedOverlay) -> bool {
    POST_COMPUTE_ADJUSTED_PROPERTIES
        .iter()
        .any(|&property| overlay.get(property).is_some())
}

/// What the host updates an element's animated style in: the record the element installed, and the overlay its
/// animations and transitions compose over that record, with the identity the overlay is published under.
pub struct AnimationWorkingSet {
    record: Arc<crate::css::style::pipeline::Record>,
    overlay: Option<(u64, AnimatedOverlay)>,
    display_before_box_type_transformation: u32,
    had_post_compute_adjusted_property: bool,
    animated_custom_properties: Vec<(RetainedUtf16FlyString, RetainedStyleValueData)>,
    /// The element's own custom properties whose values follow the font its effects set.
    custom_properties_following_font: Vec<(usize, CustomPropertyEntry)>,
    custom_properties_trigger_restyle: bool,
}

impl AnimationWorkingSet {
    pub(crate) fn record(&self) -> &Arc<crate::css::style::pipeline::Record> {
        &self.record
    }

    pub(crate) fn overlay(&self) -> Option<&AnimatedOverlay> {
        self.overlay.as_ref().map(|(_, overlay)| overlay)
    }

    /// The identity the overlay is published under, or 0 where it animates nothing.
    pub(crate) fn overlay_identity(&self) -> u64 {
        match &self.overlay {
            Some((identity, overlay)) if !overlay.is_empty() => *identity,
            _ => 0,
        }
    }

    pub(crate) fn display_before_box_type_transformation(&self) -> u32 {
        self.display_before_box_type_transformation
    }

    /// https://drafts.csswg.org/css-color-adjust-1/#determine-the-used-color-scheme
    pub(crate) fn used_color_scheme(&self, input: &FfiEffectiveColorSchemeInput) -> u8 {
        let longhands = crate::css::style::ViewLonghands::of_record(&self.record);
        let animates_color_scheme = self
            .overlay()
            .is_some_and(|overlay| overlay.get(property_id::COLOR_SCHEME).is_some());
        if !animates_color_scheme && let Ok(scheme) = u8::try_from(longhands.effective_color_scheme()) {
            return scheme;
        }
        let value = longhands.effective_value(self.overlay(), property_id::COLOR_SCHEME);
        let StyleValueData::ColorScheme(payload) = value.data() else {
            unreachable!("computed color-scheme must have color-scheme data");
        };
        // SAFETY: The input's schemes are live for the call that hands it over.
        resolve_effective_color_scheme(payload.scheme_codes.as_slice(), input.preferred_color_scheme, unsafe {
            input.document_supported_schemes()
        })
    }

    pub(crate) fn requires_post_compute_adjustments(&self) -> bool {
        self.had_post_compute_adjusted_property || self.overlay().is_some_and(animates_post_compute_adjusted_property)
    }

    /// Lets go of an overlay that composes nothing, which publishes as none.
    pub(crate) fn release_empty_overlay(&mut self) {
        if self.overlay().is_some_and(AnimatedOverlay::is_empty) {
            self.overlay = None;
        }
    }

    fn clear_animated_properties(&mut self) {
        self.animated_custom_properties.clear();
        self.custom_properties_following_font.clear();
        self.custom_properties_trigger_restyle = true;
        // NB: Ending this element's effects must preserve animated values inherited from its parent.
        self.overlay = self
            .overlay
            .take()
            .map(|(_, overlay)| overlay.clone_inherited())
            .filter(|overlay| !overlay.is_empty())
            .map(|overlay| (next_overlay_identity(), overlay));
    }

    /// Has `following`, the element's own custom properties as they compute against the font its effects set, join what
    /// the effects composed. An animation of a property wins over what the font makes of it.
    pub(super) fn set_custom_properties_following_font(&mut self, mut following: Vec<(usize, CustomPropertyEntry)>) {
        following.retain(|(name_raw, _)| {
            !self
                .animated_custom_properties
                .iter()
                .any(|(name, _)| name.raw() == *name_raw)
        });
        self.custom_properties_following_font = following;
    }

    pub(super) fn animates_custom_properties(&self) -> bool {
        !self.animated_custom_properties.is_empty()
    }

    /// Records what a sample that answered `result` found, and answers what the working set holds now: how many custom
    /// properties its effects composed, whether moving them restyles the element, and whether its composition takes
    /// the post-compute adjustments.
    pub(super) fn finish_sample(&mut self, result: &mut FfiHostAnimationSampleResult) {
        match result.outcome {
            FfiHostAnimationSampleOutcome::Unchanged => {}
            FfiHostAnimationSampleOutcome::Cleared => self.clear_animated_properties(),
            FfiHostAnimationSampleOutcome::Evaluated => {
                self.custom_properties_trigger_restyle = result.custom_properties_trigger_restyle;
                self.release_empty_overlay();
            }
        }
        result.custom_properties_trigger_restyle = self.custom_properties_trigger_restyle;
        result.animated_custom_property_count =
            self.animated_custom_properties.len() + self.custom_properties_following_font.len();
        result.requires_post_compute_adjustments = self.requires_post_compute_adjustments();
    }
}

impl AnimationSampleHost for AnimationWorkingSet {
    fn overlay_for_mutation(&mut self) -> &mut AnimatedOverlay {
        &mut self
            .overlay
            .get_or_insert_with(|| (next_overlay_identity(), AnimatedOverlay::default()))
            .1
    }

    fn set_animated_custom_properties(&mut self, values: Vec<(RetainedUtf16FlyString, RetainedStyleValueData)>) {
        for (name, value) in values {
            match self
                .animated_custom_properties
                .iter_mut()
                .find(|(existing, _)| existing.raw() == name.raw())
            {
                Some((_, existing)) => *existing = value,
                None => self.animated_custom_properties.push((name, value)),
            }
        }
    }
}

fn next_overlay_identity() -> u64 {
    NEXT_OVERLAY_IDENTITY.fetch_add(1, Ordering::Relaxed)
}

/// A working set over the record `installed` views, which an element or pseudo-element installed, whose overlay holds
/// what the record's overlay composes that the element inherits.
///
/// # Safety
/// `installed` must view a record the host holds live for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_animation_working_set_create(installed: &FfiStyleRecordView) -> *mut AnimationWorkingSet {
    // SAFETY: Guaranteed by the caller.
    let (record, installed_overlay, base_groups) = unsafe {
        (
            crate::css::style::bridge::retain_host_record(installed.longhand_table_record.cast())
                .expect("an installed record carries its longhands"),
            installed.animated_overlay(),
            installed.base_groups(),
        )
    };
    let mut display_before_box_type_transformation =
        crate::css::style::ViewLonghands::of_record(&record).display_before_box_type_transformation();
    let mut had_post_compute_adjusted_property = false;
    let mut overlay = None;
    if let Some(installed_overlay) = installed_overlay {
        // NB: The recorded pre-box-type-transformation display tracks the animated display while one is applied.
        //     When the animation stops covering `display`, re-adjustment starts over from the base style's display,
        //     or the sampled value the finished animation left behind is resurrected as the element's display.
        if installed_overlay.get(property_id::DISPLAY).is_some()
            && let Some(groups) = base_groups
        {
            display_before_box_type_transformation = crate::css::computed_value_views::ComputedValuesView::of(groups)
                .display()
                .encoded();
        }
        had_post_compute_adjusted_property = animates_post_compute_adjusted_property(installed_overlay);
        overlay = Some((next_overlay_identity(), installed_overlay.clone_inherited()));
    }
    Box::into_raw(Box::new(AnimationWorkingSet {
        record,
        overlay,
        display_before_box_type_transformation,
        had_post_compute_adjusted_property,
        animated_custom_properties: Vec::new(),
        custom_properties_following_font: Vec::new(),
        custom_properties_trigger_restyle: true,
    }))
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_animation_working_set_destroy(working_set: OwnedBox<AnimationWorkingSet>) {
    drop(working_set);
}

/// Clears what the working set's own effects composed, keeping what its overlay composes that the element inherits.
#[unsafe(no_mangle)]
pub extern "C" fn rust_animation_working_set_clear_animated_properties(working_set: &mut AnimationWorkingSet) {
    working_set.clear_animated_properties();
}

/// Whether the working set's overlay composes anything.
#[unsafe(no_mangle)]
pub extern "C" fn rust_animation_working_set_animates(working_set: &AnimationWorkingSet) -> bool {
    working_set.overlay_identity() != 0
}

/// The effective value of the longhand `property` in the working set, borrowed while it lives.
#[unsafe(no_mangle)]
pub extern "C" fn rust_animation_working_set_effective_value(
    working_set: &AnimationWorkingSet,
    property: u16,
) -> *const StyleValueData {
    crate::css::style::ViewLonghands::of_record(&working_set.record)
        .effective_value(working_set.overlay(), property)
        .pointer()
}

/// The sampled SMIL value before the cascade. SVGLength checks whether CSS can override the attribute.
#[unsafe(no_mangle)]
pub extern "C" fn rust_animation_working_set_animated_value(
    working_set: &AnimationWorkingSet,
    property: u16,
) -> *const StyleValueData {
    working_set
        .overlay()
        .and_then(|overlay| overlay.get(property))
        .map_or(std::ptr::null(), |entry| entry.value_pointer())
}

/// The value the working set's effects composed for the custom property `name_raw` names, or null, borrowed while the
/// working set lives.
#[unsafe(no_mangle)]
pub extern "C" fn rust_animation_working_set_animated_custom_property(
    working_set: &AnimationWorkingSet,
    name_raw: usize,
) -> *const StyleValueData {
    working_set
        .animated_custom_properties
        .iter()
        .find(|(name, _)| name.raw() == name_raw)
        .map_or(std::ptr::null(), |(_, value)| value.pointer())
}

/// A store of the custom properties the working set's effects composed and those following the font they set, as an
/// animation overlay over `base`, with one reference to it, or null where `held`, the animation overlay the element
/// holds, declares the same values.
///
/// # Safety
/// `held` and `base` must each be null or a live store.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_animation_working_set_custom_property_overlay(
    working_set: &AnimationWorkingSet,
    held: *const CustomPropertyStore,
    base: *const CustomPropertyStore,
) -> *const CustomPropertyStore {
    let animated = &working_set.animated_custom_properties;
    let following = &working_set.custom_properties_following_font;
    // SAFETY: Guaranteed by the caller.
    if let Some(held) = unsafe { held.as_ref() } {
        let declares = |store: &CustomPropertyStore, name_raw: usize, value: &RetainedStyleValueData| {
            store
                .own_values
                .get(&name_raw)
                .is_some_and(|entry| entry.declared.is_some() && entry.value.data() == value.data())
        };
        let holds_animated = |store: &CustomPropertyStore| {
            store.declared_count() == animated.len()
                && animated.iter().all(|(name, value)| declares(store, name.raw(), value))
        };
        let holds_both = if following.is_empty() {
            !held.follows_animated_font() && holds_animated(held)
        } else {
            held.follows_animated_font()
                && held.declared_count() == following.len()
                && following
                    .iter()
                    .all(|(name_raw, entry)| declares(held, *name_raw, &entry.value))
                && match held.sampled_beneath_animated_font() {
                    Some(sampled) => holds_animated(sampled),
                    None => animated.is_empty(),
                }
        };
        if holds_both {
            return std::ptr::null();
        }
    }
    // SAFETY: Guaranteed by the caller: a store lives in an Arc.
    let base = (!base.is_null()).then(|| unsafe {
        Arc::increment_strong_count(base);
        Arc::from_raw(base)
    });
    let entries = animated.iter().map(|(name, value)| {
        (
            name.raw(),
            CustomPropertyEntry {
                // SAFETY: The working set holds the name.
                name: unsafe { ak::Utf16FlyString::from_raw_borrowed(name.raw()) },
                value: value.clone(),
                important: false,
                declared: None,
            },
        )
    });
    let sampled = if animated.is_empty() && !following.is_empty() {
        base
    } else {
        Some(Arc::new(CustomPropertyStore::animation_overlay(entries, base)))
    };
    if following.is_empty() {
        return Arc::into_raw(sampled.expect("a sample without values that follow a font composed some"));
    }
    Arc::into_raw(Arc::new(CustomPropertyStore::overlay_following_animated_font(
        following.iter().cloned(),
        sampled,
    )))
}
