/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The small capitals that a font draws where its face lacks the forms that font-variant-caps asks for.

use crate::font::{CaseMapping, FfiShapeFeature};
use crate::harfbuzz::{self, HbAatLayoutFeatureSelectorInfo, tag};
use crate::typeface::Typeface;
use std::ffi::c_uint;

/// Which letters a font hands to its small caps variant: those that font-variant-caps asks small capitals of, where the
/// face lacks the forms asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SmallCapsSynthesis {
    None,
    LowercaseLetters,
    AllLetters,
    UppercaseLetters,
}

/// Whether any element of a list that `read` gives in parts passes the test. `read` fills the buffer from an offset, and
/// gives how many elements it wrote.
fn any_in_parts<T: Copy + Default, const N: usize>(
    read: impl Fn(c_uint, &mut c_uint, *mut T),
    test: impl Fn(&T) -> bool,
) -> bool {
    let mut buffer = [T::default(); N];
    let mut start_offset = 0;
    loop {
        let mut count = N as c_uint;
        read(start_offset, &mut count, buffer.as_mut_ptr());
        if buffer[..count as usize].iter().any(&test) {
            return true;
        }
        if (count as usize) < N {
            return false;
        }
        start_offset += count;
    }
}

fn aat_feature_has_selector(typeface: &Typeface, feature_type: u32, selector: u32) -> bool {
    any_in_parts::<HbAatLayoutFeatureSelectorInfo, 16>(
        // SAFETY: The face is live, and the buffer has space for `count` elements.
        |start_offset, count, selectors| unsafe {
            harfbuzz::hb_aat_layout_feature_type_get_selector_infos(
                typeface.face().as_ptr(),
                feature_type,
                start_offset,
                count,
                selectors,
                std::ptr::null_mut(),
            );
        },
        |info| info.enable == selector,
    )
}

fn face_has_aat_feature_type(typeface: &Typeface, feature_type: u32) -> bool {
    any_in_parts::<u32, 32>(
        // SAFETY: The face is live, and the buffer has space for `count` elements.
        |start_offset, count, types| unsafe {
            harfbuzz::hb_aat_layout_get_feature_types(typeface.face().as_ptr(), start_offset, count, types);
        },
        |&found| found == feature_type,
    )
}

/// Whether the face substitutes glyphs for the OpenType feature, which HarfBuzz maps to the AAT features of a face that
/// has a morx table rather than a GSUB table.
fn face_supports_caps_feature(typeface: &Typeface, feature: &[u8; 4]) -> bool {
    // SAFETY: The face is live.
    if unsafe { harfbuzz::hb_ot_layout_has_substitution(typeface.face().as_ptr()) } != 0 {
        return any_in_parts::<u32, 64>(
            // SAFETY: The face is live, and the buffer has space for `count` elements.
            |start_offset, count, tags| unsafe {
                harfbuzz::hb_ot_layout_table_get_feature_tags(
                    typeface.face().as_ptr(),
                    tag(*b"GSUB"),
                    start_offset,
                    count,
                    tags,
                );
            },
            |&found| found == tag(*feature),
        );
    }
    if !typeface.face().has_table(tag(*b"morx")) {
        return false;
    }
    let has_selector = |feature_type, selector| {
        face_has_aat_feature_type(typeface, feature_type) && aat_feature_has_selector(typeface, feature_type, selector)
    };
    match feature {
        b"smcp" => {
            has_selector(
                harfbuzz::AAT_LAYOUT_FEATURE_TYPE_LOWER_CASE,
                harfbuzz::AAT_LAYOUT_FEATURE_SELECTOR_LOWER_CASE_SMALL_CAPS,
            ) || has_selector(
                harfbuzz::AAT_LAYOUT_FEATURE_TYPE_LETTER_CASE,
                harfbuzz::AAT_LAYOUT_FEATURE_SELECTOR_SMALL_CAPS,
            )
        }
        b"c2sc" => has_selector(
            harfbuzz::AAT_LAYOUT_FEATURE_TYPE_UPPER_CASE,
            harfbuzz::AAT_LAYOUT_FEATURE_SELECTOR_UPPER_CASE_SMALL_CAPS,
        ),
        _ => false,
    }
}

/// The small caps synthesis of a font of the face with these features, which is not a small caps variant itself.
/// https://drafts.csswg.org/css-fonts-4/#font-variant-caps-prop
pub(crate) fn small_caps_synthesis(
    typeface: &Typeface,
    features: &[FfiShapeFeature],
    allows_synthesis: bool,
) -> SmallCapsSynthesis {
    // NB: font-variant-caps asks for the features, and font-feature-settings can turn them off again. Only the former
    //     decides which letters are drawn as small capitals the face lacks.
    let is_requested = |tag: &[u8; 4]| {
        features
            .iter()
            .any(|feature| feature.requested_by_font_variant_caps && feature.value != 0 && feature.tag == *tag)
    };
    let turns_off_by_feature_settings = |tag: &[u8; 4]| {
        features
            .iter()
            .any(|feature| feature.set_by_feature_settings && feature.value == 0 && feature.tag == *tag)
    };
    let wants_small_caps = is_requested(b"smcp");
    let wants_petite_caps = is_requested(b"pcap");
    let wants_unicase = is_requested(b"unic");
    if !wants_small_caps && !wants_petite_caps && !wants_unicase {
        return SmallCapsSynthesis::None;
    }
    let wants_all_letters = is_requested(b"c2sc") || is_requested(b"c2pc");

    let supports = |tag| face_supports_caps_feature(typeface, tag);

    // NB: A face that has small capitals draws them for the letters it lacks other forms for, from its small caps
    //     variant, which is no synthesis. A face without them synthesizes them, where font-synthesis-small-caps allows.
    // https://drafts.csswg.org/css-fonts-4/#font-synthesis-small-caps
    if !allows_synthesis && !supports(b"smcp") {
        return SmallCapsSynthesis::None;
    }

    // NB: font-feature-settings applies last, so its "smcp" 0 turns off the face's own small capitals, which the
    //     fallbacks below would otherwise draw with.
    // https://drafts.csswg.org/css-fonts-4/#feature-variation-precedence
    if supports(b"smcp") && turns_off_by_feature_settings(b"smcp") {
        return SmallCapsSynthesis::None;
    }

    // https://drafts.csswg.org/css-fonts-4/#font-variant-caps-prop
    // "If unicase is specified for a font that doesn't support that feature, the property behaves as if small-caps was
    //  applied only to lowercased uppercase letters."
    if wants_unicase {
        return if supports(b"unic") {
            SmallCapsSynthesis::None
        } else {
            SmallCapsSynthesis::UppercaseLetters
        };
    }

    // https://drafts.csswg.org/css-fonts-4/#font-variant-caps-prop
    // "If either petite-caps or all-petite-caps is specified for a font that doesn't support these features, the
    //  property behaves as if small-caps or all-small-caps, respectively, had been specified."
    if wants_petite_caps && supports(b"pcap") && (!wants_all_letters || supports(b"c2pc")) {
        return SmallCapsSynthesis::None;
    }
    // NB: The face draws the small capitals that small-caps and all-small-caps ask for with its own features. Those that
    //     petite-caps and all-petite-caps fall back to come from the small caps variant, which turns them on.
    if !wants_petite_caps && supports(b"smcp") && (!wants_all_letters || supports(b"c2sc")) {
        return SmallCapsSynthesis::None;
    }

    // "For backwards compatibility with CSS 2.1, if small-caps or all-small-caps is specified but small-caps glyphs are
    //  not available for a given font, user agents should simulate a small-caps font, for example by taking a normal
    //  font and replacing the glyphs for lowercase letters with scaled versions of the glyphs for uppercase characters
    //  (replacing the glyphs for both upper and lowercase letters in the case of all-small-caps)."
    if wants_all_letters {
        SmallCapsSynthesis::AllLetters
    } else {
        SmallCapsSynthesis::LowercaseLetters
    }
}

/// What the font that draws the small capitals of another font has in place of what that font has.
pub(crate) struct SmallCapsVariant {
    /// `Lowercase` for the face's own small capitals, and `Uppercase` for synthesized ones.
    pub case_mapping: CaseMapping,
    pub font_size_multiplier: f32,
    pub features: Vec<FfiShapeFeature>,
}

impl SmallCapsVariant {
    /// The variant of a font of the face with these features: the face's own small capitals where it has them, and
    /// synthesized ones otherwise.
    pub fn of(typeface: &Typeface, features: &[FfiShapeFeature]) -> Self {
        // NB: The variant leaves out the features that font-variant-caps turns on to substitute the face's own small,
        //     petite or unicase capitals for the letters it draws, so that it draws each letter as a small capital once.
        //     Those that font-feature-settings sets stay, as it applies last.
        let is_caps_feature =
            |feature: &FfiShapeFeature| matches!(&feature.tag, b"smcp" | b"c2sc" | b"pcap" | b"c2pc" | b"unic");
        let mut features: Vec<_> = features
            .iter()
            .filter(|feature| !is_caps_feature(feature) || feature.set_by_feature_settings)
            .copied()
            .collect();

        // NB: A face that has small capitals draws its letters in lowercase with them.
        if face_supports_caps_feature(typeface, b"smcp") {
            if !features.iter().any(|feature| feature.tag == *b"smcp") {
                features.push(FfiShapeFeature {
                    tag: *b"smcp",
                    value: 1,
                    ..Default::default()
                });
            }
            return Self {
                case_mapping: CaseMapping::Lowercase,
                font_size_multiplier: 1.0,
                features,
            };
        }

        // NB: Small capitals are drawn at 70% of the font size, as in other engines.
        Self {
            case_mapping: CaseMapping::Uppercase,
            font_size_multiplier: 0.7,
            features,
        }
    }
}
