/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How the styles, variations and faces of this crate map to those of CoreText.

use super::service::{OT_NAME_ID_POSTSCRIPT_NAME, casefold};
use crate::face::{FacesOfData, HarfBuzzFace};
use crate::font::FfiVariationAxis;
use crate::harfbuzz::{OT_NAME_ID_FONT_FAMILY, OT_NAME_ID_TYPOGRAPHIC_FAMILY, tag as tag_number};

const K_CT_FONT_OPTIONS_PREVENT_AUTO_ACTIVATION: usize = 1 << 0;
const K_CT_FONT_OPTIONS_PREVENT_AUTO_DOWNLOAD: usize = 1 << 1;
pub(super) const INSTALLED_FONT_OPTIONS: usize =
    K_CT_FONT_OPTIONS_PREVENT_AUTO_ACTIVATION | K_CT_FONT_OPTIONS_PREVENT_AUTO_DOWNLOAD;

// Matching a descriptor separately can start a download. Creation with options always gives a best match, even for
// a missing family, and the family name on the font can be in another language.
pub(super) fn match_family<Font>(
    requested: &[u16],
    create: impl FnOnce(usize) -> Option<(Font, Vec<u16>)>,
    face_of: impl FnOnce(&Font) -> Option<HarfBuzzFace>,
) -> Option<(Font, Vec<u16>)> {
    let (font, family) = create(INSTALLED_FONT_OPTIONS)?;
    if requested != family.as_slice() {
        let folded = casefold(requested);
        if folded != casefold(&family) && !face_of(&font)?.family_names().any(|name| casefold(&name) == folded) {
            return None;
        }
    }
    Some((font, family))
}

/// A coordinate of a variation of CoreText, which names an axis by the number of its tag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Coordinate {
    pub(super) tag: i64,
    pub(super) value: f64,
}

/// https://developer.apple.com/documentation/appkit/nsfont/weight
/// CoreText gives weights from -1 to 1. These are the weights of the AppKit constants from ultraLight to black, which
/// stand for the CSS weights from 100 to 900.
pub(super) fn core_text_weight(css_weight: u16) -> f64 {
    const WEIGHTS: [f64; 9] = [-0.8, -0.6, -0.4, 0.0, 0.23, 0.3, 0.4, 0.56, 0.62];
    let position = (f64::from(css_weight.clamp(100, 900)) - 100.0) / 100.0;
    let index = (position as usize).min(WEIGHTS.len() - 2);
    WEIGHTS[index] + (WEIGHTS[index + 1] - WEIGHTS[index]) * (position - index as f64)
}

/// https://learn.microsoft.com/en-us/typography/opentype/spec/os2#uswidthclass
/// CoreText gives widths from -1 to 1, with 0 for the normal width. Use the change from the normal width, which the
/// width classes give in percent.
pub(super) fn core_text_width(width_class: u16) -> f64 {
    const PERCENTAGES: [f64; 9] = [50.0, 62.5, 75.0, 87.5, 100.0, 112.5, 125.0, 150.0, 200.0];
    (PERCENTAGES[usize::from(width_class.clamp(1, 9)) - 1] - 100.0) / 100.0
}

/// https://drafts.csswg.org/css-fonts-4/#valdef-font-style-oblique-angle
/// CoreText gives slants from -1 to 1, where 1 is 30 degrees. An italic or oblique style asks for the default angle of
/// an oblique style, 14 degrees.
pub(super) fn core_text_slant(slope: u8) -> f64 {
    if slope == 0 { 0.0 } else { 14.0 / 30.0 }
}

/// A variation with coordinates set on top of it.
pub(super) fn with_coordinates(mut variation: Vec<Coordinate>, coordinates: &[FfiVariationAxis]) -> Vec<Coordinate> {
    for coordinate in coordinates {
        let tag = i64::from(tag_number(coordinate.tag));
        let value = f64::from(coordinate.value);
        match variation.iter_mut().find(|existing| existing.tag == tag) {
            Some(existing) => existing.value = value,
            None => variation.push(Coordinate { tag, value }),
        }
    }
    variation
}

/// The first named instance of a face, counted from 0, whose coordinates are the variation of a CoreText font.
pub(super) fn named_instance_with_variation(face: &HarfBuzzFace, variation: &[Coordinate]) -> Option<u32> {
    let axes = face.axis_infos();
    if axes.is_empty() {
        return None;
    }
    // CoreText leaves the axes at their default values out of the variation.
    let values: Vec<_> = axes
        .iter()
        .map(|axis| {
            variation
                .iter()
                .find(|coordinate| coordinate.tag == i64::from(axis.tag))
                .map_or(f64::from(axis.default_value), |coordinate| coordinate.value)
        })
        .collect();
    (0..face.listed_instance_count()).find(|&instance| {
        // CoreText rounds some coordinates that the font gives in 16.16 fixed point.
        face.named_instance_coordinates(instance, axes.len())
            .is_some_and(|coordinates| {
                coordinates
                    .iter()
                    .zip(&values)
                    .all(|(&coordinate, value)| (f64::from(coordinate) - value).abs() <= 0.001)
            })
    })
}

/// The coordinates of a named instance of a face, counted from 0. A face does not have to list its default instance, and
/// then the index after the last instance selects it, which has none here.
pub(super) fn coordinates_of_named_instance(face: &HarfBuzzFace, instance: u32) -> Option<Vec<FfiVariationAxis>> {
    let axes = face.axis_infos();
    if axes.is_empty() {
        return None;
    }
    let coordinates = face.named_instance_coordinates(instance, axes.len())?;
    let axis_tags = axes.iter().map(|axis| axis.tag.to_be_bytes());
    Some(
        axis_tags
            .zip(coordinates)
            .map(|(tag, value)| FfiVariationAxis { tag, value })
            .collect(),
    )
}

/// The face index in a font file for a font that CoreText gives. This is the face with the same PostScript name, or
/// else a face of the same family with a named instance at the variation of the font, or that face by itself if no
/// named instance is at the variation. The upper 16 bits of the index select the named instance.
pub(super) fn face_index_of(
    data: &[u8],
    postscript_name: &[u16],
    family: Option<&[u16]>,
    variation: &[Coordinate],
) -> Option<u32> {
    let mut instance_match = None;
    let mut family_match = None;
    let mut read = |index: u32, face: &HarfBuzzFace| {
        if face.name(OT_NAME_ID_POSTSCRIPT_NAME).as_deref() == Some(postscript_name) {
            return Some(index);
        }
        if !variation.is_empty() && family.is_some() && instance_match.is_none() {
            let face_family = face
                .name(OT_NAME_ID_TYPOGRAPHIC_FAMILY)
                .or_else(|| face.name(OT_NAME_ID_FONT_FAMILY));
            if face_family.as_deref() == family {
                family_match = family_match.or(Some(index));
                instance_match =
                    named_instance_with_variation(face, variation).map(|instance| index | ((instance + 1) << 16));
            }
        }
        None
    };
    let faces = FacesOfData::new(data);
    let name_match = (0..faces.count()).find_map(|index| faces.read(index, |face| read(index, face)));
    name_match.or(instance_match).or(family_match)
}

/// The face index of a font depends on its file, its PostScript name and its variation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct FileFaceKey {
    path: Vec<u8>,
    postscript_name: Vec<u16>,
    /// The tags with the bits of the values, sorted.
    coordinates: Vec<(i64, u64)>,
}

impl FileFaceKey {
    pub(super) fn new(path: Vec<u8>, postscript_name: Vec<u16>, variation: &[Coordinate]) -> Self {
        let mut coordinates: Vec<_> = variation
            .iter()
            .map(|coordinate| (coordinate.tag, coordinate.value.to_bits()))
            .collect();
        coordinates.sort_unstable();
        Self {
            path,
            postscript_name,
            coordinates,
        }
    }
}

/// A family whose name starts with '.' is hidden, and no name matches it.
pub(super) fn is_family_that_a_name_matches(family: &[u16]) -> bool {
    family.first().is_some_and(|&first| first != u16::from(b'.'))
}

/// The directories with installed fonts, and the font files that macOS downloads on demand.
pub(super) fn installed_font_paths(
    home_directory: &[u8],
    available_font_files: impl Iterator<Item = Vec<u8>>,
) -> Vec<Vec<u8>> {
    let mut paths = vec![
        b"/System/Library/Fonts".to_vec(),
        b"/Library/Fonts".to_vec(),
        [home_directory, b"/Library/Fonts"].concat(),
    ];
    paths.extend(available_font_files.filter(|path| path.starts_with(b"/System/Library/AssetsV2/")));
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_near(value: f64, expected: f64) -> bool {
        (value - expected).abs() < 1e-9
    }

    #[test]
    fn styles_map_to_the_traits_of_core_text() {
        for (css_weight, expected) in [
            (1, -0.8),
            (100, -0.8),
            (400, 0.0),
            (450, 0.115),
            (700, 0.4),
            (850, 0.59),
            (900, 0.62),
            (1000, 0.62),
        ] {
            assert!(is_near(core_text_weight(css_weight), expected), "{css_weight}");
        }
        for (width_class, expected) in [(0, -0.5), (1, -0.5), (4, -0.125), (5, 0.0), (9, 1.0), (99, 1.0)] {
            assert!(is_near(core_text_width(width_class), expected), "{width_class}");
        }
        assert_eq!(
            [0, 1, 2].map(core_text_slant),
            [0.0, 0.4666666666666667, 0.4666666666666667]
        );
    }

    #[test]
    fn coordinates_replace_those_of_a_variation() {
        let weight = i64::from(tag_number(*b"wght"));
        let width = i64::from(tag_number(*b"wdth"));
        let variation = vec![Coordinate {
            tag: weight,
            value: 400.0,
        }];
        let axis = |tag: &[u8; 4], value| FfiVariationAxis { tag: *tag, value };
        assert_eq!(
            with_coordinates(variation, &[axis(b"wdth", 75.0), axis(b"wght", 700.0)]),
            [
                Coordinate {
                    tag: weight,
                    value: 700.0
                },
                Coordinate {
                    tag: width,
                    value: 75.0
                }
            ]
        );
    }

    #[test]
    fn the_key_of_a_file_face_ignores_the_order_of_the_coordinates() {
        let key = |coordinates: &[(i64, f64)]| {
            let variation: Vec<_> = coordinates
                .iter()
                .map(|&(tag, value)| Coordinate { tag, value })
                .collect();
            FileFaceKey::new(b"/fonts/a.ttc".to_vec(), vec![0x41], &variation)
        };
        assert_eq!(key(&[(1, 2.0), (3, 4.0)]), key(&[(3, 4.0), (1, 2.0)]));
        assert_ne!(key(&[(1, 2.0)]), key(&[(1, 2.5)]));
        assert_ne!(key(&[(1, 2.0)]), key(&[]));
    }

    #[test]
    fn hidden_families_match_no_name() {
        let is_matched = |family: &str| is_family_that_a_name_matches(&family.encode_utf16().collect::<Vec<_>>());
        assert!(is_matched("Helvetica"));
        assert!(!is_matched(".SF NS"));
        assert!(!is_matched(""));
    }

    #[test]
    fn downloaded_fonts_are_listed_by_file() {
        let files = [
            "/System/Library/Fonts/Helvetica.ttc",
            "/System/Library/AssetsV2/a/PingFang.ttc",
        ];
        let files = files.into_iter().map(|path| path.as_bytes().to_vec());
        assert_eq!(
            installed_font_paths(b"/Users/someone", files),
            [
                &b"/System/Library/Fonts"[..],
                b"/Library/Fonts",
                b"/Users/someone/Library/Fonts",
                b"/System/Library/AssetsV2/a/PingFang.ttc",
            ]
        );
    }

    mod with_faces {
        use super::*;
        use crate::font_data::FontData;
        use crate::system_fonts::test_support::font_path;

        fn utf16(text: &str) -> Vec<u16> {
            text.encode_utf16().collect()
        }

        #[test]
        fn family_matching_never_requests_a_download_or_accepts_a_substitute() {
            #[derive(Clone, Copy, Debug, PartialEq)]
            enum Face {
                Ordinary,
                Downloadable,
                Downloaded,
                Substitute,
            }
            let lookup = |faces: &[Face]| {
                match_family(
                    &utf16("Example"),
                    |options| {
                        assert_ne!(options & 1, 0);
                        let face = faces
                            .iter()
                            .copied()
                            .find(|face| *face != Face::Downloadable || options & 2 == 0);
                        Some(match face {
                            Some(face) => (face, utf16("Example")),
                            None => (Face::Substitute, utf16("Substitute")),
                        })
                    },
                    |_| None,
                )
                .map(|(face, _)| face)
            };
            assert_eq!(lookup(&[]), None);
            assert_eq!(lookup(&[Face::Downloadable]), None);
            assert_eq!(lookup(&[Face::Ordinary]), Some(Face::Ordinary));
            assert_eq!(lookup(&[Face::Downloaded]), Some(Face::Downloaded));
            assert_eq!(lookup(&[Face::Downloadable, Face::Downloaded]), Some(Face::Downloaded));
        }

        #[test]
        fn only_family_names_identify_a_family_in_another_language() {
            let localized = utf16("ラト");
            let lookup = |requested: &str| {
                match_family(
                    &utf16(requested),
                    |_| Some(((), localized.clone())),
                    |_| {
                        let bytes = include_bytes!(concat!(
                            env!("CARGO_MANIFEST_DIR"),
                            "/../../../Tests/LibGfx/test-inputs/fonts/text.ttf"
                        ));
                        crate::face::load(bytes, 0).ok()
                    },
                )
                .map(|(_, family)| family)
            };
            assert_eq!(lookup("lAtO"), Some(localized.clone()));
            assert_eq!(lookup("ラト"), Some(localized.clone()));
            assert_eq!(lookup("Lato Bold"), None);
            assert_eq!(lookup("Lato-Bold"), None);
            assert_eq!(lookup("Unknown"), None);
        }

        fn names_of(data: &FontData, index: u32) -> (Vec<u16>, Vec<u16>) {
            let typeface = data.typeface(index, None).unwrap();
            let name = |name_id| typeface.face().name(name_id).unwrap();
            (name(OT_NAME_ID_POSTSCRIPT_NAME), name(OT_NAME_ID_FONT_FAMILY))
        }

        #[test]
        fn a_postscript_name_finds_a_face_before_its_family_does() {
            let data = FontData::of_installed_file(&font_path("styles.ttc")).unwrap();
            let (postscript_name, family) = names_of(&data, 1);
            let variation = [Coordinate { tag: 1, value: 2.0 }];
            let index = |name: &[u16], family: Option<&[u16]>, variation: &[Coordinate]| {
                face_index_of(data.bytes(), name, family, variation)
            };
            assert_eq!(index(&postscript_name, Some(&family), &variation), Some(1));
            // Only a font with a variation can be a face with another name.
            let unknown = utf16("Unknown");
            assert_eq!(index(&unknown, Some(&family), &variation), Some(0));
            assert_eq!(index(&unknown, Some(&family), &[]), None);
            assert_eq!(index(&unknown, None, &variation), None);
            assert_eq!(index(&unknown, Some(&unknown), &variation), None);
        }

        #[test]
        fn a_variation_selects_the_named_instance_at_its_coordinates() {
            let data = FontData::of_installed_file(&font_path("mono-emoji.ttf")).unwrap();
            let (_, family) = names_of(&data, 0);
            let weight = |value| Coordinate {
                tag: i64::from(tag_number(*b"wght")),
                value,
            };
            let typeface = data.typeface(0, None).unwrap();
            let instance = |variation: &[Coordinate]| named_instance_with_variation(typeface.face(), variation);
            // The instances have the weights 300, 400 and 700, and 400 is the default weight.
            assert_eq!(instance(&[weight(300.0)]), Some(0));
            assert_eq!(instance(&[weight(700.0005)]), Some(2));
            assert_eq!(instance(&[weight(700.01)]), None);
            assert_eq!(instance(&[]), Some(1));

            let coordinates = |instance| coordinates_of_named_instance(typeface.face(), instance);
            let bold = FfiVariationAxis {
                tag: *b"wght",
                value: 700.0,
            };
            assert_eq!(coordinates(2), Some(vec![bold]));
            assert_eq!(coordinates(3), None);

            let index =
                |variation: &[Coordinate]| face_index_of(data.bytes(), &utf16("Unknown"), Some(&family), variation);
            assert_eq!(index(&[weight(700.0)]), Some(3 << 16));
            assert_eq!(index(&[weight(500.0)]), Some(0));
        }
    }
}
