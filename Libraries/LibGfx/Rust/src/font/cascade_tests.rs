/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::system_fonts::test_support::{pending_faces, typeface_of_file};

const TEXT: EmojiPresentation = EmojiPresentation {
    is_emoji: false,
    forced: false,
};
const LOWERCASE_A: &[UnicodeRange] = &[UnicodeRange {
    first: 0x61,
    last: 0x61,
}];
const A: u32 = 0x61;
const B: u32 = 0x62;
const LIGA_OFF: FfiShapeFeature = FfiShapeFeature {
    tag: *b"liga",
    value: 0,
    set_by_feature_settings: false,
    requested_by_font_variant_caps: false,
};

fn synthesis_request() -> FontSynthesisRequest {
    FontSynthesisRequest {
        weight: 400,
        slope: 0,
        oblique_angle: 14.0,
        allows_weight: true,
        allows_style: true,
        allows_small_caps: true,
    }
}

fn request(point_size: f32) -> FaceFontRequest {
    FaceFontRequest {
        point_size,
        variations: Vec::new(),
        features: Vec::new(),
        synthesis: synthesis_request(),
        synthesizes_bold: None,
        claims_slant: false,
        metrics_overrides: FfiFontRequest::at_size(point_size).metrics_overrides,
        palette: Default::default(),
    }
}

fn text_font(point_size: f32) -> FontHandle {
    request(point_size).font(&typeface_of_file("text.ttf"))
}

/// What makes the font of a pending face that has loaded, and the font.
fn loaded_face(point_size: f32) -> ((FaceFontRequest, RenderingTypeface), FontHandle) {
    let typeface = typeface_of_file("text.ttf");
    let slot = RenderingTypeface::default();
    slot.set(Some(typeface.clone()));
    let request = request(point_size);
    let font = request.font(&typeface);
    ((request, slot), font)
}

fn system_fallback(features: Vec<FfiShapeFeature>) -> SystemFallbackStyle {
    SystemFallbackStyle {
        point_size: 12.0,
        style: FfiFaceStyle {
            weight: 400,
            width: 5,
            slope: 0,
        },
        features: features.into(),
        variations: Box::default(),
        synthesis: synthesis_request(),
    }
}

fn add_pending_face(
    cascade: &mut FontCascadeListBuilder,
    ranges: &[UnicodeRange],
    face_id: u64,
    state: PendingFontState,
    font: Option<(FaceFontRequest, RenderingTypeface)>,
) {
    pending_faces::register(face_id, state);
    cascade.add_pending_face(ranges, face_id, state, font);
}

fn live_font_for_code_point(
    cascade: &FrozenFontList,
    code_point: u32,
    presentation: EmojiPresentation,
) -> Cow<'_, FontHandle> {
    cascade.live_font_for_code_point(code_point, presentation, &pending_faces::resolve)
}

fn build_on(mut cascade: FontCascadeListBuilder, font: &FontHandle) -> Arc<FrozenFontList> {
    cascade.add(font.clone(), &[]);
    cascade.set_last_resort_font(font.clone());
    cascade.build()
}

#[test]
fn a_generic_family_defers_to_color_emoji_for_default_emoji_presentation() {
    let text = request(12.0).font(&typeface_of_file("mono-emoji.ttf"));
    let color = request(12.0).font(&typeface_of_file("colrv1-noname.ttf"));
    let make_cascade = |kind, with_color| {
        let mut cascade = FontCascadeListBuilder::default();
        let mut family = FontCascadeListBuilder::default();
        family.add(text.clone(), &[]);
        cascade.extend(family, kind);
        if with_color {
            cascade.add(color.clone(), &[]);
        }
        cascade.build()
    };
    let generic = make_cascade(FamilyKind::Generic, true);
    let named = make_cascade(FamilyKind::Named, true);
    let outline_only = make_cascade(FamilyKind::Generic, false);
    assert!(!generic.resolves_like(&named));

    const GRIN: u32 = 0x1f600;
    let presentation = |is_emoji, forced| EmojiPresentation { is_emoji, forced };
    let (normal, emoji, outline) = (
        presentation(true, false),
        presentation(true, true),
        presentation(false, true),
    );
    for lookup in [live_font_for_code_point, FrozenFontList::font_for_code_point_borrowed] {
        assert_eq!(*lookup(&generic, GRIN, normal), color);
        assert_eq!(*lookup(&generic, GRIN, outline), text);
        assert_eq!(*lookup(&named, GRIN, normal), text);
        assert_eq!(*lookup(&named, GRIN, emoji), color);
        assert_eq!(*lookup(&outline_only, GRIN, normal), text);
    }

    // No font here has a glyph for the mark, and U+034F COMBINING GRAPHEME JOINER needs none.
    for (mark, length) in [(0x301, 2), (0x34f, 3)] {
        let cluster = [0xd83d, 0xde00, mark];
        for (cascade, font) in [(&generic, &color), (&named, &text), (&outline_only, &text)] {
            let (cluster_font, cluster_length) =
                cascade.font_for_cluster(&cluster, normal, CaseLanguage::Default, None);
            assert_eq!((&*cluster_font, cluster_length), (font, length));
        }
    }
}

#[test]
fn a_pending_font_only_hides_its_unicode_range() {
    let font = text_font(16.0);
    let mut cascade = FontCascadeListBuilder::default();
    add_pending_face(&mut cascade, LOWERCASE_A, 1, PendingFontState::Invisible, None);
    let cascade = build_on(cascade, &font);
    assert!(live_font_for_code_point(&cascade, A, TEXT).is_invisible());
    assert!(!live_font_for_code_point(&cascade, B, TEXT).is_invisible());
    assert_eq!(
        live_font_for_code_point(&cascade, A, TEXT),
        live_font_for_code_point(&cascade, A, TEXT)
    );
    assert_eq!(*cascade.live_first_available_font(), font);
}

#[test]
fn a_pending_font_does_not_load_fallback_fonts() {
    let font = text_font(16.0);
    let mut cascade = FontCascadeListBuilder::default();
    let everything = &[UnicodeRange::EVERYTHING];
    add_pending_face(&mut cascade, everything, 2, PendingFontState::Visible, None);
    add_pending_face(&mut cascade, everything, 3, PendingFontState::Invisible, None);
    let cascade = build_on(cascade, &font);
    assert_eq!(*live_font_for_code_point(&cascade, A, TEXT), font);
    assert_eq!(pending_faces::resolves_of(3), 0);
}

#[test]
fn a_pending_font_can_resolve_synchronously_without_loading_fallbacks() {
    let (face, local_font) = loaded_face(24.0);
    let fallback_font = text_font(16.0);
    let mut cascade = FontCascadeListBuilder::default();
    add_pending_face(&mut cascade, LOWERCASE_A, 4, PendingFontState::Invisible, Some(face));
    add_pending_face(&mut cascade, LOWERCASE_A, 5, PendingFontState::Invisible, None);
    let cascade = build_on(cascade, &fallback_font);
    assert_eq!(*live_font_for_code_point(&cascade, B, TEXT), fallback_font);
    assert_eq!(pending_faces::resolves_of(4), 0);
    assert_eq!(*live_font_for_code_point(&cascade, A, TEXT), local_font);
    assert_eq!(*live_font_for_code_point(&cascade, A, TEXT), local_font);
    // NB: A live lookup asks the document about the face each time.
    assert_eq!(pending_faces::resolves_of(4), 2);
    assert_eq!(pending_faces::resolves_of(5), 0);
}

#[test]
fn a_pending_font_becoming_resident_replaces_the_ascii_fallback() {
    let fallback_font = text_font(16.0);
    let slot = RenderingTypeface::default();
    let mut cascade = FontCascadeListBuilder::default();
    let face = Some((request(24.0), slot.clone()));
    add_pending_face(&mut cascade, LOWERCASE_A, 6, PendingFontState::Visible, face);
    let cascade = build_on(cascade, &fallback_font);
    assert_eq!(*live_font_for_code_point(&cascade, A, TEXT), fallback_font);
    let typeface = typeface_of_file("text.ttf");
    slot.set(Some(typeface.clone()));
    assert_eq!(
        *live_font_for_code_point(&cascade, A, TEXT),
        request(24.0).font(&typeface)
    );
}

#[test]
fn the_first_available_font_resolves_resident_faces_in_cascade_order() {
    let fallback_font = text_font(16.0);
    let slot = RenderingTypeface::default();
    let mut cascade = FontCascadeListBuilder::default();
    let space = &[UnicodeRange {
        first: 0x20,
        last: 0x20,
    }];
    let face = Some((request(24.0), slot.clone()));
    add_pending_face(&mut cascade, LOWERCASE_A, 7, PendingFontState::Invisible, None);
    add_pending_face(&mut cascade, space, 8, PendingFontState::Invisible, face);
    let everything = &[UnicodeRange::EVERYTHING];
    add_pending_face(&mut cascade, everything, 9, PendingFontState::Visible, None);
    let cascade = build_on(cascade, &fallback_font);
    assert_eq!(*cascade.live_first_available_font(), fallback_font);
    let typeface = typeface_of_file("text.ttf");
    slot.set(Some(typeface.clone()));
    assert_eq!(*cascade.live_first_available_font(), request(24.0).font(&typeface));
    assert_eq!(pending_faces::resolves_of(7), 0);
    assert_eq!(pending_faces::resolves_of(9), 0);
}

#[test]
fn a_loaded_font_precedes_a_pending_font_of_a_later_family() {
    let font = text_font(16.0);
    let mut cascade = FontCascadeListBuilder::default();
    cascade.add(font.clone(), &[]);
    let mut later_family = FontCascadeListBuilder::default();
    let everything = &[UnicodeRange::EVERYTHING];
    add_pending_face(&mut later_family, everything, 10, PendingFontState::Invisible, None);
    cascade.extend(later_family, FamilyKind::Named);
    cascade.set_last_resort_font(font.clone());
    let cascade = cascade.build();
    assert_eq!(*live_font_for_code_point(&cascade, A, TEXT), font);
    assert_eq!(pending_faces::resolves_of(10), 0);
}

#[test]
fn a_failed_font_allows_loading_the_next_face() {
    let mut cascade = FontCascadeListBuilder::default();
    let everything = &[UnicodeRange::EVERYTHING];
    add_pending_face(&mut cascade, everything, 11, PendingFontState::Failed, None);
    add_pending_face(&mut cascade, everything, 12, PendingFontState::Invisible, None);
    cascade.set_last_resort_font(text_font(16.0));
    assert!(live_font_for_code_point(&cascade.build(), A, TEXT).is_invisible());
}

// A system fallback font applies the features its request asks for, as the cascade's own fonts do, whether the memo of
// the fallback fonts already knew its typeface or not.
#[test]
fn the_system_fallback_gets_the_requested_features() {
    let last_resort = text_font(16.0);
    let fallback_features = |features: &[FfiShapeFeature]| {
        let mut cascade = FontCascadeListBuilder::default();
        cascade.add(last_resort.clone(), LOWERCASE_A);
        cascade.set_last_resort_font(last_resort.clone());
        cascade.set_system_fallback(system_fallback(features.to_vec()));
        let font = cascade.build().font_for_code_point(0x41, TEXT);
        assert_ne!(font, last_resort);
        font.shape_features().to_vec()
    };
    assert_eq!(fallback_features(&[LIGA_OFF]), [LIGA_OFF]);
    assert_eq!(fallback_features(&[LIGA_OFF]), [LIGA_OFF]);
    assert_eq!(fallback_features(&[]), []);
}

// A frozen lookup answers the same question as the live one, without entering the document.
#[test]
fn a_frozen_lookup_matches_the_live_lookup() {
    let mut cascade = FontCascadeListBuilder::default();
    cascade.add(text_font(24.0), LOWERCASE_A);
    let cascade = build_on(cascade, &text_font(16.0));
    for code_point in [A, B, 0x7a] {
        assert_eq!(
            cascade.font_for_code_point_borrowed(code_point, TEXT),
            live_font_for_code_point(&cascade, code_point, TEXT)
        );
    }
}

// https://drafts.csswg.org/css-fonts-4/#font-display-timeline
// A face in its block period renders invisibly and one in its swap period renders with the fallback, and the frozen
// lookup decides that from the period the cascade recorded, not by resolving.
#[test]
fn a_frozen_lookup_renders_a_pending_face_without_resolving_it() {
    let font = text_font(16.0);
    let build = |face_id, state| {
        let mut cascade = FontCascadeListBuilder::default();
        add_pending_face(&mut cascade, LOWERCASE_A, face_id, state, None);
        build_on(cascade, &font)
    };

    let blocking = build(13, PendingFontState::Invisible);
    assert!(blocking.font_for_code_point(A, TEXT).is_invisible());
    assert!(!blocking.font_for_code_point(B, TEXT).is_invisible());

    let swapping = build(14, PendingFontState::Visible);
    assert_eq!(swapping.font_for_code_point(A, TEXT), font);

    // Not one of those lookups resolved a face: the periods came from the cascade.
    assert_eq!(pending_faces::resolves_of(13) + pending_faces::resolves_of(14), 0);

    // Both faces are waiting for the document to request their loads, which is what starts them.
    assert_eq!(request_wanted_pending_faces(pending_faces::resolve), 2);
    assert_eq!(pending_faces::resolves_of(13) + pending_faces::resolves_of(14), 2);
}

// A face whose display period has already failed contributes nothing and does not block the faces after it.
#[test]
fn a_frozen_lookup_leaves_out_a_failed_pending_face() {
    let (face, local_font) = loaded_face(24.0);
    let mut cascade = FontCascadeListBuilder::default();
    add_pending_face(&mut cascade, LOWERCASE_A, 15, PendingFontState::Failed, None);
    add_pending_face(&mut cascade, LOWERCASE_A, 16, PendingFontState::Visible, Some(face));
    let cascade = build_on(cascade, &text_font(16.0));
    assert_eq!(cascade.font_for_code_point(A, TEXT), local_font);
}

#[test]
fn a_comparison_includes_what_pending_faces_select() {
    let fallback = text_font(16.0);
    let (face, resident) = loaded_face(24.0);
    let build = |face_id, state, ranges: &[UnicodeRange], font| {
        let mut cascade = FontCascadeListBuilder::default();
        add_pending_face(&mut cascade, ranges, face_id, state, font);
        build_on(cascade, &fallback)
    };
    let first = build(17, PendingFontState::Visible, LOWERCASE_A, None);
    let lowercase_b = &[UnicodeRange { first: B, last: B }];
    assert!(first.resolves_like(&first));
    assert!(first.resolves_like(&build(17, PendingFontState::Visible, LOWERCASE_A, None)));
    assert!(!first.resolves_like(&build(18, PendingFontState::Visible, LOWERCASE_A, None)));
    assert!(!first.resolves_like(&build(17, PendingFontState::Invisible, LOWERCASE_A, None)));
    assert!(!first.resolves_like(&build(17, PendingFontState::Visible, lowercase_b, None)));
    let resolved = build(17, PendingFontState::Visible, LOWERCASE_A, Some(face));
    assert!(!first.resolves_like(&resolved));

    let mut loaded = FontCascadeListBuilder::default();
    loaded.add(resident, LOWERCASE_A);
    assert!(build_on(loaded, &fallback).resolves_like(&resolved));
    assert_eq!(pending_faces::resolves_of(17) + pending_faces::resolves_of(18), 0);
}

#[test]
fn a_comparison_distinguishes_resident_faces_during_fallback() {
    let fallback = text_font(16.0);
    let (face, resident) = loaded_face(24.0);
    for state in [PendingFontState::Visible, PendingFontState::Invisible] {
        let build = |completed| {
            let mut cascade = FontCascadeListBuilder::default();
            add_pending_face(&mut cascade, LOWERCASE_A, 19, state, None);
            if completed {
                cascade.add(resident.clone(), LOWERCASE_A);
            } else {
                let face = Some(face.clone());
                add_pending_face(&mut cascade, LOWERCASE_A, 20, PendingFontState::Visible, face);
            }
            build_on(cascade, &fallback)
        };
        let before = build(false);
        let after = build(true);
        assert!(before.resolves_like(&build(false)));
        assert!(after.resolves_like(&build(true)));
        assert!(!before.resolves_like(&after));
        assert!(!after.resolves_like(&before));
        for (cascade, point_size) in [(before, 16.0), (after, 24.0)] {
            let font = cascade.font_for_code_point(A, TEXT);
            assert_eq!(font.facts().request.point_size, point_size);
            assert_eq!(font.is_invisible(), state == PendingFontState::Invisible);
        }
    }
}

#[test]
fn a_comparison_includes_fallback_fonts() {
    let fonts = [text_font(16.0), text_font(24.0)];
    let build = |last_resort: &FontHandle, fallback: Option<&FontHandle>| {
        let mut cascade = FontCascadeListBuilder::default();
        cascade.set_last_resort_font(last_resort.clone());
        if let Some(fallback) = fallback {
            let mut family = FontCascadeListBuilder::default();
            family.add(fallback.clone(), &[]);
            cascade.extend_fallback(family);
        }
        cascade.build()
    };
    assert!(!build(&fonts[0], None).resolves_like(&build(&fonts[1], None)));
    assert!(!build(&fonts[0], Some(&fonts[0])).resolves_like(&build(&fonts[0], Some(&fonts[1]))));
    assert!(build(&fonts[0], Some(&fonts[0])).resolves_like(&build(&fonts[0], Some(&fonts[0]))));
}

#[test]
fn the_system_fallback_applies_variations_and_synthesis_on_each_lookup() {
    let last_resort = text_font(16.0);
    let make_cascade = |allows_style, weight| {
        let mut cascade = FontCascadeListBuilder::default();
        cascade.add(last_resort.clone(), LOWERCASE_A);
        cascade.set_last_resort_font(last_resort.clone());
        let style = system_fallback(Vec::new());
        cascade.set_system_fallback(SystemFallbackStyle {
            style: FfiFaceStyle {
                slope: 2,
                ..style.style
            },
            variations: Box::new([FfiVariationAxis {
                tag: *b"wght",
                value: weight,
            }]),
            synthesis: FontSynthesisRequest {
                slope: 2,
                oblique_angle: -20.0,
                allows_style,
                ..style.synthesis
            },
            ..style
        });
        cascade.build()
    };

    let oblique = make_cascade(true, 450.0);
    let upright = make_cascade(false, 450.0);
    let heavier = make_cascade(true, 630.0);
    assert!(!oblique.resolves_like(&upright));
    assert!(!oblique.resolves_like(&heavier));

    let weight = |font: &FontHandle| font.facts().request.variations.as_slice()[0].value;
    let oblique_angle = |font: &FontHandle| font.facts().request.synthesis.oblique_angle;
    for lookup in [FrozenFontList::font_for_code_point_borrowed, live_font_for_code_point] {
        for code_point in [0x4e2d, 0x41] {
            let font = lookup(&oblique, code_point, TEXT);
            assert_ne!(*font, last_resort);
            assert_eq!(weight(&font), 450.0);
            assert_eq!(weight(&lookup(&heavier, code_point, TEXT)), 630.0);
            assert_eq!(oblique_angle(&lookup(&upright, code_point, TEXT)), 0.0);
            if font.typeface().facts().style.slope == 0 {
                assert_eq!(oblique_angle(&font), -20.0);
            }
        }
    }
}

#[test]
fn the_system_font_of_a_missing_mark_draws_the_whole_cluster() {
    // The fonts of the tests have no combining marks, so a capital letter that only the system font covers stands in.
    const MARK: u16 = 0x41;
    let letter_font = text_font(16.0);
    let mut cascade = FontCascadeListBuilder::default();
    cascade.add(letter_font.clone(), LOWERCASE_A);
    cascade.set_last_resort_font(letter_font.clone());
    cascade.set_system_fallback(system_fallback(Vec::new()));
    let cascade = cascade.build();
    assert_eq!(*cascade.font_for_code_point_borrowed(A, TEXT), letter_font);

    let (font, length) = cascade.font_for_cluster(&[0x61, MARK], TEXT, CaseLanguage::Default, None);
    assert_eq!(length, 2);
    assert_eq!(*font, cascade.font_for_code_point(u32::from(MARK), TEXT));
    assert_ne!(*font, letter_font);
}

#[test]
fn cluster_coverage_stops_at_the_first_missing_mark() {
    for (base, mark) in [
        (0x71, 0x336),
        (0x71, 0x20dd),
        (0x71, 0x1ab0),
        (0x5d0, 0x5b0),
        (0x628, 0x64e),
        (0x915, 0x93f),
        (0xe01, 0xe34),
    ] {
        let text = [base, mark];
        let prefix =
            |has_mark| supported_cluster_prefix(&text, |cp| cp == u32::from(base) || has_mark, |_| false, |_| 0);
        assert_eq!(prefix(false), 1);
        assert_eq!(prefix(true), 2);
    }
}

#[test]
fn a_long_cluster_checks_each_glyph_once_and_only_normalizes_short_prefixes() {
    let mut text = vec![0x71];
    text.extend(std::iter::repeat_n(0x301, 1024));
    text.push(0x336);
    let mut checks = 0;
    let length = supported_cluster_prefix(
        &text,
        |cp| {
            checks += 1;
            cp != 0x336
        },
        |_| false,
        |_| panic!("no single character decomposes to this many marks"),
    );
    assert_eq!(length, text.len() - 1);
    assert_eq!(checks, text.len());
}
