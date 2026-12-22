/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The face of a typeface: its HarfBuzz face, and what its tables say about it.

use crate::font::{BoundingBoxInFontUnits, FfiVariationAxis};
use crate::harfbuzz::{self, HbBlob, HbFace, HbFont, HbOtNameEntry, HbOtVarAxisInfo, tag};
use crate::sfnt;
use ak::{Utf16FlyString, Utf16String};
use std::ffi::{CStr, c_uint, c_void};
use std::mem::ManuallyDrop;
use std::ptr::{self, NonNull};

const UPRIGHT_SLOPE: u8 = 0;
const ITALIC_SLOPE: u8 = 1;
const OBLIQUE_SLOPE: u8 = 2;

/// A reference to a HarfBuzz blob.
struct Blob(NonNull<HbBlob>);

impl Blob {
    /// Takes over the reference that the caller has to the blob.
    ///
    /// # Safety
    ///
    /// `blob` must be a live blob with a reference that the caller gives up.
    unsafe fn adopt(blob: *mut HbBlob) -> Self {
        Self(NonNull::new(blob).expect("HarfBuzz gives an empty blob rather than null"))
    }

    fn bytes(&self) -> &[u8] {
        let mut length: c_uint = 0;
        // SAFETY: This owns a reference to the blob, whose data stays where it is for as long as the blob lives.
        unsafe {
            let data = harfbuzz::hb_blob_get_data(self.0.as_ptr(), &raw mut length);
            ak::slice_from_raw_parts(data.cast(), length as usize)
        }
    }
}

impl Drop for Blob {
    fn drop(&mut self) {
        // SAFETY: This owns the reference that it releases.
        unsafe { harfbuzz::hb_blob_destroy(self.0.as_ptr()) };
    }
}

/// Reads big-endian values, as font data stores them.
#[derive(Clone, Copy)]
pub(crate) struct TableReader<'a>(&'a [u8]);

impl<'a> TableReader<'a> {
    fn bytes_at(self, offset: usize, length: usize) -> Option<&'a [u8]> {
        self.0.get(offset..)?.get(..length)
    }

    pub(crate) fn contains(self, offset: usize, length: usize) -> bool {
        self.bytes_at(offset, length).is_some()
    }

    pub(crate) fn u16_at(self, offset: usize) -> u16 {
        u16::from_be_bytes([self.0[offset], self.0[offset + 1]])
    }

    pub(crate) fn i16_at(self, offset: usize) -> i16 {
        self.u16_at(offset) as i16
    }
}

/// One table of a face, kept while it is read. Like FreeType, it counts a table as missing if its length is 0 or if it
/// ends after the end of the font data, and it uses the first entry of the table directory with the tag.
pub(crate) struct FontTable {
    blob: Blob,
    range: std::ops::Range<usize>,
}

impl FontTable {
    pub(crate) fn reader(&self) -> TableReader<'_> {
        TableReader(&self.blob.bytes()[self.range.clone()])
    }
}

/// A reference to an immutable HarfBuzz face, which any number of threads can read at once.
struct HarfBuzzFace(NonNull<HbFace>);

impl Drop for HarfBuzzFace {
    fn drop(&mut self) {
        // SAFETY: This owns the reference that it releases.
        unsafe { harfbuzz::hb_face_destroy(self.0.as_ptr()) };
    }
}

// SAFETY, for the methods: this owns a reference to the face, so the face is live, and so are the entries, blobs and
//         strings that it lends. HarfBuzz writes no more elements than the counts that it is given say there is space
//         for.
impl HarfBuzzFace {
    /// Takes over the reference that the caller has to the face.
    ///
    /// # Safety
    ///
    /// `face` must be a live face with a reference that the caller gives up, and the font data that it reads must outlive
    /// the result.
    unsafe fn adopt(face: *mut HbFace) -> Self {
        Self(NonNull::new(face).expect("HarfBuzz gives an empty face rather than null"))
    }

    /// The face index. The upper 16 bits select a named instance, counting from 1.
    fn index(&self) -> u32 {
        // SAFETY: See above.
        unsafe { harfbuzz::hb_face_get_index(self.0.as_ptr()) }
    }

    fn table(&self, tag: u32) -> FontTable {
        // SAFETY: See above.
        let blob = unsafe { Blob::adopt(harfbuzz::hb_face_reference_blob(self.0.as_ptr())) };
        let data = blob.bytes();
        if !data.is_empty() {
            // The upper 16 bits of the index select a named instance, not a face.
            let range = sfnt::find_table(data, self.index() & 0xFFFF, tag).unwrap_or(0..0);
            return FontTable { blob, range };
        }

        // A face without data of its own, such as one that CoreText gives, has only its tables.
        let blob = self.reference_table(tag);
        let range = 0..blob.bytes().len();
        FontTable { blob, range }
    }

    /// Whether the face has a table, by the same rules as `table`, without reading the table.
    fn has_table(&self, tag: u32) -> bool {
        let face = self.0.as_ptr();
        // SAFETY: See above.
        let blob = unsafe { Blob::adopt(harfbuzz::hb_face_reference_blob(face)) };
        if !blob.bytes().is_empty() {
            return sfnt::find_table(blob.bytes(), self.index() & 0xFFFF, tag).is_some();
        }

        // A face without data of its own lists its tables without copying them.
        // SAFETY: See above.
        unsafe {
            let mut tag_count = harfbuzz::hb_face_get_table_tags(face, 0, ptr::null_mut(), ptr::null_mut());
            let mut tags = vec![0; tag_count as usize];
            harfbuzz::hb_face_get_table_tags(face, 0, &raw mut tag_count, tags.as_mut_ptr());
            tags.contains(&tag)
        }
    }

    fn reference_table(&self, tag: u32) -> Blob {
        // SAFETY: See above.
        unsafe { Blob::adopt(harfbuzz::hb_face_reference_table(self.0.as_ptr(), tag)) }
    }

    /// A name of the face from its name table, in US English, or else in the first language that the face has it in.
    fn name(&self, name_id: u32) -> Option<Vec<u16>> {
        let face = self.0.as_ptr();
        let mut entry_count: c_uint = 0;
        // SAFETY: See above. HarfBuzz keeps every language that it gives.
        let (entries, english) = unsafe {
            let entries = harfbuzz::hb_ot_name_list_names(face, &raw mut entry_count);
            let language = |tag: &CStr| harfbuzz::hb_language_from_string(tag.as_ptr().cast(), -1);
            (
                ak::slice_from_raw_parts(entries, entry_count as usize),
                [language(c"en"), language(c"en-us")],
            )
        };
        let has_name = |entry: &&HbOtNameEntry| entry.name_id == name_id && !entry.language.is_null();
        let language = entries
            .iter()
            .filter(has_name)
            .find(|entry| english.contains(&entry.language))
            .or_else(|| entries.iter().find(has_name))?
            .language;
        // SAFETY: See above. Without a buffer, HarfBuzz only gives the length of the name.
        let length =
            unsafe { harfbuzz::hb_ot_name_get_utf16(face, name_id, language, ptr::null_mut(), ptr::null_mut()) };
        if length == 0 || length == c_uint::MAX {
            return None;
        }
        // One code unit is for the terminator.
        let mut name = vec![0; length as usize + 1];
        let mut capacity = length + 1;
        // SAFETY: See above.
        unsafe { harfbuzz::hb_ot_name_get_utf16(face, name_id, language, &raw mut capacity, name.as_mut_ptr()) };
        name.truncate(capacity as usize);
        Some(name)
    }

    fn axis_infos(&self) -> Vec<HbOtVarAxisInfo> {
        // SAFETY: See above.
        unsafe {
            let mut axis_count = harfbuzz::hb_ot_var_get_axis_count(self.0.as_ptr());
            let mut infos = vec![HbOtVarAxisInfo::default(); axis_count as usize];
            harfbuzz::hb_ot_var_get_axis_infos(self.0.as_ptr(), 0, &raw mut axis_count, infos.as_mut_ptr());
            infos.truncate(axis_count as usize);
            infos
        }
    }

    /// The coordinates of a named instance, counted from 0, or None if the face has no such instance.
    fn named_instance_coordinates(&self, instance: u32, axis_count: usize) -> Option<Vec<f32>> {
        let mut coordinates = vec![0.0; axis_count];
        let mut coordinate_count = axis_count as c_uint;
        // SAFETY: See above.
        let count = unsafe {
            harfbuzz::hb_ot_var_named_instance_get_design_coords(
                self.0.as_ptr(),
                instance,
                &raw mut coordinate_count,
                coordinates.as_mut_ptr(),
            )
        };
        (count as usize == axis_count).then_some(coordinates)
    }

    /// The number of named instances that the upper 16 bits of a face index can select. If no instance of a face has the
    /// default coordinates, FreeType adds an instance with them after the others. It gives a face with only CFF outlines
    /// no named instances.
    ///
    /// https://learn.microsoft.com/en-us/typography/opentype/spec/fvar#instancerecord
    fn named_instance_count(&self) -> u32 {
        let has_table = |name| self.has_table(tag(name));
        if has_table(*b"CFF ") && !has_table(*b"glyf") && !has_table(*b"CFF2") {
            return 0;
        }
        let axes = self.axis_infos();
        if axes.is_empty() {
            return 0;
        }

        // SAFETY: See above.
        let instance_count = unsafe { harfbuzz::hb_ot_var_get_named_instance_count(self.0.as_ptr()) };
        let has_default_coordinates = |instance| {
            self.named_instance_coordinates(instance, axes.len())
                .is_some_and(|coordinates| {
                    coordinates
                        .iter()
                        .zip(&axes)
                        .all(|(&coordinate, axis)| coordinate == axis.default_value)
                })
        };
        if (0..instance_count).any(has_default_coordinates) {
            instance_count
        } else {
            instance_count + 1
        }
    }
}

/// HarfBuzz looks names up by their language, and a record of the Unicode platform has no language, so read such a
/// record here. Its string is UTF-16BE.
///
/// https://learn.microsoft.com/en-us/typography/opentype/spec/name#platform-ids
fn unicode_platform_name(table: TableReader, name_id: u32) -> Option<Vec<u16>> {
    if !table.contains(0, 6) {
        return None;
    }
    let record_count = usize::from(table.u16_at(2));
    let storage_offset = usize::from(table.u16_at(4));
    (0..record_count)
        .map(|index| 6 + 12 * index)
        .take_while(|&record| table.contains(record, 12))
        .filter(|&record| table.u16_at(record) == 0 && u32::from(table.u16_at(record + 6)) == name_id)
        .find_map(|record| {
            let length = usize::from(table.u16_at(record + 8));
            let offset = storage_offset + usize::from(table.u16_at(record + 10));
            if length == 0 {
                return None;
            }
            let (code_units, _) = table.bytes_at(offset, length)?.as_chunks::<2>();
            // Some fonts end a name with U+0000.
            let code_units = code_units
                .iter()
                .map(|&bytes| u16::from_be_bytes(bytes))
                .take_while(|&code_unit| code_unit != 0);
            let mut name = Vec::with_capacity(length / 2);
            for character in char::decode_utf16(code_units) {
                let character = character.unwrap_or(char::REPLACEMENT_CHARACTER);
                name.extend_from_slice(character.encode_utf16(&mut [0; 2]));
            }
            Some(name)
        })
}

/// https://learn.microsoft.com/en-us/typography/opentype/spec/name#name-ids
fn read_family(face: &HarfBuzzFace) -> Option<Vec<u16>> {
    // A face has a WWS family name only if its typographic family also differs in styles other than weight, width and
    // slope, such as optical size. CSS tells the faces of a family apart only by weight, width and slope, so such a
    // face is in a family of its own.
    [
        harfbuzz::OT_NAME_ID_WWS_FAMILY,
        harfbuzz::OT_NAME_ID_TYPOGRAPHIC_FAMILY,
        harfbuzz::OT_NAME_ID_FONT_FAMILY,
    ]
    .into_iter()
    .find_map(|name_id| {
        face.name(name_id)
            .or_else(|| unicode_platform_name(face.table(tag(*b"name")).reader(), name_id))
            .filter(|name| !name.is_empty())
    })
}

/// https://learn.microsoft.com/en-us/typography/opentype/spec/cmap#windows-platform-platform-id--3
fn has_windows_symbol_encoding(cmap: TableReader) -> bool {
    const WINDOWS_PLATFORM_ID: u16 = 3;
    const SYMBOL_ENCODING_ID: u16 = 0;

    if !cmap.contains(0, 4) {
        return false;
    }
    let record_count = usize::from(cmap.u16_at(2));
    (0..record_count)
        .map(|index| 4 + 8 * index)
        .take_while(|&record| cmap.contains(record, 4))
        .any(|record| cmap.u16_at(record) == WINDOWS_PLATFORM_ID && cmap.u16_at(record + 2) == SYMBOL_ENCODING_ID)
}

// https://learn.microsoft.com/en-us/typography/opentype/spec/os2#fsselection
const ITALIC_SELECTION_BIT: u16 = 1 << 0;
const OBLIQUE_SELECTION_BIT: u16 = 1 << 9;

// https://learn.microsoft.com/en-us/typography/opentype/spec/head
const BOLD_MAC_STYLE_BIT: u16 = 1 << 0;
const ITALIC_MAC_STYLE_BIT: u16 = 1 << 1;

/// The weight and the width use the scales of the OS/2 table. The slope is 0 for upright, 1 for italic and 2 for
/// oblique.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FfiFaceStyle {
    pub weight: u16,
    pub width: u16,
    pub slope: u8,
}

fn read_declared_style(head: TableReader, os2: TableReader) -> FfiFaceStyle {
    let mut style = FfiFaceStyle {
        weight: 400,
        width: 5,
        slope: UPRIGHT_SLOPE,
    };

    let mac_style = if head.contains(44, 2) { head.u16_at(44) } else { 0 };

    // https://learn.microsoft.com/en-us/typography/opentype/spec/os2
    if os2.contains(0, 64) {
        style.weight = os2.u16_at(4);
        style.width = os2.u16_at(6);
        let selection = os2.u16_at(62);
        if selection & OBLIQUE_SELECTION_BIT != 0 {
            style.slope = OBLIQUE_SLOPE;
        } else if selection & ITALIC_SELECTION_BIT != 0 {
            style.slope = ITALIC_SLOPE;
        }
    } else if mac_style & BOLD_MAC_STYLE_BIT != 0 {
        style.weight = 700;
    }
    if style.slope == UPRIGHT_SLOPE && mac_style & ITALIC_MAC_STYLE_BIT != 0 {
        style.slope = ITALIC_SLOPE;
    }
    style
}

/// Vertical metrics in font units at the default coordinates, with y up.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FfiFaceVerticalMetrics {
    pub ascender: i32,
    pub descender: i32,
    pub line_gap: i32,
    /// The sxHeight of the OS/2 table, or 0 if the table does not give it.
    pub x_height: i32,
}

/// The ascender, the descender, the line gap and the x-height at the default coordinates. A font adds the deltas of its
/// variations.
fn read_vertical_metrics(face: &HarfBuzzFace, os2: TableReader) -> FfiFaceVerticalMetrics {
    let mut metrics = FfiFaceVerticalMetrics::default();
    // SAFETY: The face is live. The font is this function's own, and HarfBuzz writes only to the locals.
    unsafe {
        // A new font has the scale of the face, so positions are in font units.
        let font = harfbuzz::hb_font_create(face.0.as_ptr());
        harfbuzz::hb_font_set_var_coords_normalized(font, ptr::null(), 0);

        harfbuzz::hb_ot_metrics_get_position_with_fallback(
            font,
            harfbuzz::OT_METRICS_TAG_HORIZONTAL_ASCENDER,
            &raw mut metrics.ascender,
        );
        harfbuzz::hb_ot_metrics_get_position_with_fallback(
            font,
            harfbuzz::OT_METRICS_TAG_HORIZONTAL_DESCENDER,
            &raw mut metrics.descender,
        );
        let mut position = 0;
        if harfbuzz::hb_ot_metrics_get_position(font, harfbuzz::OT_METRICS_TAG_HORIZONTAL_LINE_GAP, &raw mut position)
            != 0
        {
            metrics.line_gap = position;
        }
        if harfbuzz::hb_ot_metrics_get_position(font, harfbuzz::OT_METRICS_TAG_X_HEIGHT, &raw mut position) != 0 {
            metrics.x_height = position;
        }

        harfbuzz::hb_font_destroy(font);
    }

    // https://learn.microsoft.com/en-us/typography/opentype/spec/os2
    // NB: Some fonts leave the ascender and descender of their hhea table at 0, and give them only in their OS/2 table.
    //     Such a font takes them from the OS/2 typo metrics instead, or from its win metrics where those are 0 too.
    if metrics.ascender == 0 && metrics.descender == 0 {
        if os2.contains(68, 4) && (os2.i16_at(68) != 0 || os2.i16_at(70) != 0) {
            metrics.ascender = i32::from(os2.i16_at(68));
            metrics.descender = i32::from(os2.i16_at(70));
            metrics.line_gap = if os2.contains(72, 2) {
                i32::from(os2.i16_at(72))
            } else {
                0
            };
        } else if os2.contains(74, 4) {
            metrics.ascender = i32::from(os2.u16_at(74));
            metrics.descender = -i32::from(os2.u16_at(76));
            metrics.line_gap = 0;
        }
    }
    metrics
}

struct VariationAxis {
    tag: u32,
    minimum: f32,
    /// The default value, or the value of the named instance that the face index selects.
    face_value: f32,
    maximum: f32,
}

/// https://learn.microsoft.com/en-us/typography/opentype/spec/fvar
fn read_axes(face: &HarfBuzzFace) -> Box<[VariationAxis]> {
    let infos = face.axis_infos();

    // The upper 16 bits of the face index select a named instance, counting from 1, and the face starts at its
    // coordinates. An index that no instance has selects the default coordinates.
    let instance_coordinates = (face.index() >> 16)
        .checked_sub(1)
        .and_then(|instance| face.named_instance_coordinates(instance, infos.len()));

    infos
        .iter()
        .enumerate()
        .map(|(index, axis)| {
            let face_value = instance_coordinates
                .as_ref()
                .map_or(axis.default_value, |coordinates| coordinates[index]);
            VariationAxis {
                tag: axis.tag,
                minimum: axis.min_value,
                face_value: face_value.clamp(axis.min_value, axis.max_value),
                maximum: axis.max_value,
            }
        })
        .collect()
}

/// https://learn.microsoft.com/en-us/typography/opentype/spec/os2#uswidthclass
fn width_class_for_percentage(percentage: f32) -> u16 {
    const CLASS_PERCENTAGES: [f32; 9] = [50.0, 62.5, 75.0, 87.5, 100.0, 112.5, 125.0, 150.0, 200.0];
    let mut nearest = 0;
    for (index, class_percentage) in CLASS_PERCENTAGES.iter().enumerate() {
        if (class_percentage - percentage).abs() < (CLASS_PERCENTAGES[nearest] - percentage).abs() {
            nearest = index;
        }
    }
    nearest as u16 + 1
}

fn style_for_variations(
    declared_style: FfiFaceStyle,
    axes: &[VariationAxis],
    variations: &[FfiVariationAxis],
) -> FfiFaceStyle {
    let mut weight = i32::from(declared_style.weight);
    let mut width = declared_style.width;
    let mut italic = None;
    let mut slant = None;
    for axis in axes {
        // The last variation of an axis applies.
        let value = variations
            .iter()
            .rfind(|variation| variation.tag == axis.tag)
            .map_or(axis.face_value, |variation| {
                variation.value.clamp(axis.minimum, axis.maximum)
            });

        match axis.tag {
            harfbuzz::OT_TAG_VAR_AXIS_WEIGHT => weight = value.round() as i32,
            harfbuzz::OT_TAG_VAR_AXIS_WIDTH => width = width_class_for_percentage(value),
            harfbuzz::OT_TAG_VAR_AXIS_ITALIC => italic = Some(value),
            harfbuzz::OT_TAG_VAR_AXIS_SLANT => slant = Some(value),
            _ => {}
        }
    }

    // https://learn.microsoft.com/en-us/typography/opentype/spec/dvaraxisreg
    // An ital or slnt axis decides whether the face is italic or oblique, in place of the tables.
    let slope = if italic.map_or(declared_style.slope == ITALIC_SLOPE, |italic| italic >= 0.5) {
        ITALIC_SLOPE
    } else if slant.map_or(declared_style.slope == OBLIQUE_SLOPE, |slant| slant != 0.0) {
        OBLIQUE_SLOPE
    } else {
        UPRIGHT_SLOPE
    };

    FfiFaceStyle {
        // CSS font weights start at 1, but some fonts give 0.
        weight: weight.clamp(1, 1000) as u16,
        width: width.clamp(1, 9),
        slope,
    }
}

/// The union of all glyph bounding boxes as the `head` table records it, or an empty box if the face has no usable
/// `head` table, as bitmap-only faces do.
fn read_bounding_box(face: &HarfBuzzFace, units_per_em: u16) -> BoundingBoxInFontUnits {
    let blob = face.reference_table(tag(*b"head"));
    let head = TableReader(blob.bytes());

    // https://learn.microsoft.com/en-us/typography/opentype/spec/head
    // xMin, yMin, xMax and yMax are big-endian int16 values at byte offsets 36, 38, 40 and 42 of a 54-byte table.
    const HEAD_TABLE_SIZE: usize = 54;
    if !head.contains(0, HEAD_TABLE_SIZE) {
        return BoundingBoxInFontUnits::default();
    }
    BoundingBoxInFontUnits {
        x_min: head.i16_at(36),
        y_min: head.i16_at(38),
        x_max: head.i16_at(40),
        y_max: head.i16_at(42),
        units_per_em,
    }
}

/// What the tables of a face say about it.
#[repr(C)]
pub struct FfiFaceFacts {
    /// The immutable `hb_face_t`, which the face owns.
    pub harfbuzz_face: *mut c_void,
    /// The word of an `AK::Utf16FlyString`, which the face owns. The name is empty if the face has none.
    pub family: usize,
    pub vertical_metrics: FfiFaceVerticalMetrics,
    pub glyph_count: u32,
    pub units_per_em: u16,
    pub bounding_box: BoundingBoxInFontUnits,
    pub style: FfiFaceStyle,
    /// Whether the face has a cmap subtable of the Windows symbol encoding, which marks a font of symbols rather than of
    /// text, even where its other subtables map letters (to ornaments, e.g.).
    pub is_symbol_font: bool,
    pub has_weight_axis: bool,
    /// Whether the face has an axis that makes it italic or slanted.
    pub has_slope_axis: bool,
    /// Whether the face has hvgl outlines, which only CoreText draws.
    pub has_hvgl_table: bool,
}

/// A face and everything that is read from its tables, which never changes.
pub struct Face {
    facts: FfiFaceFacts,
    /// The style that the OS/2 and head tables give, which the axes of a variable face can change.
    declared_style: FfiFaceStyle,
    axes: Box<[VariationAxis]>,
    family_contains_emoji: bool,
    // NB: The facts lend these to C++.
    _family: Utf16FlyString,
    harfbuzz_face: HarfBuzzFace,
}

impl Face {
    fn read(face: HarfBuzzFace) -> Self {
        let harfbuzz_face = face.0.as_ptr();
        // SAFETY: The face is live.
        let (units_per_em, glyph_count) = unsafe {
            harfbuzz::hb_face_make_immutable(harfbuzz_face);
            (
                harfbuzz::hb_face_get_upem(harfbuzz_face) as u16,
                harfbuzz::hb_face_get_glyph_count(harfbuzz_face),
            )
        };
        let family = read_family(&face).unwrap_or_default();
        let family_contains_emoji = family
            .windows(5)
            .any(|name| name.iter().copied().eq("emoji".encode_utf16()));
        let family = Utf16FlyString::from_utf16(&family);
        let os2 = face.table(tag(*b"OS/2"));
        let declared_style = read_declared_style(face.table(tag(*b"head")).reader(), os2.reader());
        let axes = read_axes(&face);
        let has_axis = |tag| axes.iter().any(|axis| axis.tag == tag);
        Self {
            facts: FfiFaceFacts {
                harfbuzz_face: harfbuzz_face.cast(),
                family: family.raw_identity(),
                vertical_metrics: read_vertical_metrics(&face, os2.reader()),
                glyph_count,
                units_per_em,
                bounding_box: read_bounding_box(&face, units_per_em),
                style: style_for_variations(declared_style, &axes, &[]),
                is_symbol_font: has_windows_symbol_encoding(face.table(tag(*b"cmap")).reader()),
                has_weight_axis: has_axis(harfbuzz::OT_TAG_VAR_AXIS_WEIGHT),
                has_slope_axis: has_axis(harfbuzz::OT_TAG_VAR_AXIS_ITALIC) || has_axis(harfbuzz::OT_TAG_VAR_AXIS_SLANT),
                has_hvgl_table: face.has_table(tag(*b"hvgl")),
            },
            declared_style,
            axes,
            family_contains_emoji,
            _family: family,
            harfbuzz_face: face,
        }
    }
}

// SAFETY: A face never changes after `read`, and HarfBuzz lets any number of threads read an immutable `hb_face_t` at
//         once.
unsafe impl Send for Face {}
// SAFETY: See the Send implementation above.
unsafe impl Sync for Face {}

impl Face {
    pub(crate) fn facts(&self) -> &FfiFaceFacts {
        &self.facts
    }

    pub(crate) fn harfbuzz_face(&self) -> *mut HbFace {
        self.harfbuzz_face.0.as_ptr()
    }

    pub(crate) fn table(&self, tag: u32) -> FontTable {
        self.harfbuzz_face.table(tag)
    }

    pub(crate) fn has_table(&self, tag: u32) -> bool {
        self.harfbuzz_face.has_table(tag)
    }

    /// NOTE: This is a heuristic approach to determine if a font is an emoji font.
    ///       AFAIK there is no definitive way to know this from the font data itself.
    ///
    /// # Safety
    ///
    /// `font` must be a live HarfBuzz font of the face.
    pub(crate) unsafe fn is_emoji_font(&self, font: *mut HbFont) -> bool {
        // 1. If the family name contains "emoji", it's probably an emoji font.

        // 2. Check for color font tables and absence of regular text glyphs.
        let has_glyph = |character: char| {
            let mut glyph_id = 0;
            // SAFETY: The caller guarantees that the font is live.
            unsafe { harfbuzz::hb_font_get_nominal_glyph(font, character.into(), &raw mut glyph_id) != 0 }
        };
        let looks_like_text = has_glyph('A') && has_glyph('a');

        // NB: HarfBuzz validates the entire COLR table when asked about layers or paints.
        //     Checking the table directory avoids paging in megabytes of glyph data during font fallback.
        let has_color_tables = || {
            let has_table = |name| self.has_table(tag(name));
            has_table(*b"COLR")
                || has_table(*b"SVG ")
                || has_table(*b"sbix")
                || (has_table(*b"CBDT") && has_table(*b"CBLC"))
        };

        !looks_like_text && (self.family_contains_emoji || has_color_tables())
    }
}

/// Checks that font data has a face that FreeType loads as an SFNT font and that HarfBuzz reads. `sfnt::validate_face`
/// has the rules by which FreeType loads the tables of a face, and HarfBuzz tells which faces and named instances it
/// reads. The upper 16 bits of the index select a named instance, from 1.
fn validate(data: &[u8], index: u32) -> Result<(), &'static str> {
    let face_index = index & 0xFFFF;
    sfnt::validate_face(data, face_index)?;

    // SAFETY: The blob reads `data`, and both it and the face are gone before this returns. Data that is not too large
    //         for `sfnt::validate_face` has a length that a `c_uint` holds.
    let face = unsafe {
        let blob = Blob::adopt(harfbuzz::hb_blob_create(
            data.as_ptr().cast(),
            data.len() as c_uint,
            harfbuzz::MEMORY_MODE_READONLY,
            ptr::null_mut(),
            None,
        ));
        if face_index >= harfbuzz::hb_face_count(blob.0.as_ptr()) {
            return Err("Font data has no face that HarfBuzz can read");
        }
        HarfBuzzFace::adopt(harfbuzz::hb_face_create(blob.0.as_ptr(), index))
    };
    if (index >> 16) > face.named_instance_count() {
        return Err("Font face has no such named instance");
    }
    Ok(())
}

/// Checks that font data has a face that loads, as `validate` does. Returns null if it does, or else why it does not,
/// which is `error_length` bytes long.
///
/// # Safety
/// `data` must be valid for `length` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn face_rust_validate(
    data: *const u8,
    length: usize,
    index: u32,
    error_length: &mut usize,
) -> *const u8 {
    // SAFETY: The caller guarantees that `data` is valid for `length` bytes.
    let data = unsafe { ak::slice_from_raw_parts(data, length) };
    crate::woff::report(validate(data, index), error_length)
}

/// Reads an `hb_face_t`, and takes over the caller's reference to it.
///
/// # Safety
/// `harfbuzz_face` must be a live `hb_face_t` with a reference that the caller gives up, and the font data that it reads
/// must outlive the result, which `face_rust_destroy` must destroy.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn face_rust_create(harfbuzz_face: *mut c_void) -> *mut Face {
    // SAFETY: Guaranteed by the caller.
    let face = unsafe { HarfBuzzFace::adopt(harfbuzz_face.cast()) };
    Box::into_raw(Box::new(Face::read(face)))
}

/// # Safety
/// `face` must be a face from `face_rust_create` that nothing uses any more.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn face_rust_destroy(face: *mut Face) {
    // SAFETY: Guaranteed by the caller.
    drop(unsafe { Box::from_raw(face) });
}

/// What the tables of the face say, for as long as the face lives.
#[unsafe(no_mangle)]
pub extern "C" fn face_rust_facts(face: &Face) -> &FfiFaceFacts {
    &face.facts
}

/// Writes the style of the face with these variations applied to `style`.
///
/// # Safety
/// `variations` must be valid for `variation_count` axes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn face_rust_style_for_variations(
    face: &Face,
    variations: *const FfiVariationAxis,
    variation_count: usize,
    style: &mut FfiFaceStyle,
) {
    // SAFETY: Guaranteed by the caller.
    let variations = unsafe { ak::slice_from_raw_parts(variations, variation_count) };
    *style = style_for_variations(face.declared_style, &face.axes, variations);
}

/// Whether a font of the face is an emoji font.
///
/// # Safety
/// `harfbuzz_font` must be a live `hb_font_t` of the face.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn face_rust_is_emoji_font(face: &Face, harfbuzz_font: *mut c_void) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { face.is_emoji_font(harfbuzz_font.cast()) }
}

/// A name of an `hb_face_t` from its name table, in US English, or else in the first language that the face has it in.
/// Returns the word of an `AK::Utf16String`, which the caller takes over, or 0 if the face does not have the name.
///
/// # Safety
/// `harfbuzz_face` must be a live `hb_face_t`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn face_rust_name(harfbuzz_face: *mut c_void, name_id: u32) -> usize {
    // SAFETY: Guaranteed by the caller, whose reference this does not release.
    let face = ManuallyDrop::new(unsafe { HarfBuzzFace::adopt(harfbuzz_face.cast()) });
    face.name(name_id)
        .map_or(0, |name| Utf16String::from_utf16(&name).into_raw())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_platform_name_reads_past_unusable_records() {
        let mut table = Vec::new();
        let mut push = |values: &[u16]| table.extend(values.iter().flat_map(|value| value.to_be_bytes()));
        push(&[0, 3, 6 + 3 * 12]);
        // The platform, the encoding, the language, the name, and the length and offset of its string.
        push(&[3, 1, 0x409, 1, 2, 0]);
        push(&[0, 3, 0, 1, 8, 100]);
        push(&[0, 3, 0, 1, 10, 2]);
        push(&[0x58, 0x41, 0xD800, 0x42, 0, 0x43]);
        assert_eq!(
            unicode_platform_name(TableReader(&table), 1),
            Some(vec![0x41, 0xFFFD, 0x42])
        );
        assert_eq!(unicode_platform_name(TableReader(&table), 16), None);
    }

    #[test]
    fn axes_replace_the_declared_style() {
        let declared_style = FfiFaceStyle {
            weight: 0,
            width: 5,
            slope: ITALIC_SLOPE,
        };
        assert_eq!(style_for_variations(declared_style, &[], &[]).weight, 1);

        let axis = |tag, minimum, face_value, maximum| VariationAxis {
            tag,
            minimum,
            face_value,
            maximum,
        };
        let axes = [
            axis(harfbuzz::OT_TAG_VAR_AXIS_WEIGHT, 100.0, 400.0, 900.0),
            axis(harfbuzz::OT_TAG_VAR_AXIS_WIDTH, 50.0, 100.0, 200.0),
            axis(harfbuzz::OT_TAG_VAR_AXIS_ITALIC, 0.0, 0.0, 1.0),
            axis(harfbuzz::OT_TAG_VAR_AXIS_SLANT, -10.0, 0.0, 0.0),
        ];
        let variation = |tag, value| FfiVariationAxis { tag, value };
        assert_eq!(
            style_for_variations(declared_style, &axes, &[]),
            FfiFaceStyle {
                weight: 400,
                width: 5,
                slope: UPRIGHT_SLOPE,
            }
        );
        assert_eq!(
            style_for_variations(
                declared_style,
                &axes,
                &[
                    variation(harfbuzz::OT_TAG_VAR_AXIS_WEIGHT, 200.0),
                    variation(harfbuzz::OT_TAG_VAR_AXIS_WEIGHT, 1000.0),
                    variation(harfbuzz::OT_TAG_VAR_AXIS_WIDTH, 80.0),
                    variation(harfbuzz::OT_TAG_VAR_AXIS_SLANT, -5.0),
                ]
            ),
            FfiFaceStyle {
                weight: 900,
                width: 3,
                slope: OBLIQUE_SLOPE,
            }
        );
    }
}
