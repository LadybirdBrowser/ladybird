/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The HarfBuzz face of a typeface, and how to read what its tables say about it.

use crate::font::{BoundingBoxInFontUnits, FfiVariationAxis};
use crate::harfbuzz::{self, HarfBuzzFont, HbBlob, HbFace, HbOtNameEntry, HbOtVarAxisInfo, HbVariation, tag};
use crate::sfnt;
use crate::text_shaping::TEXT_SHAPING_RESOLUTION;
use std::ffi::{CStr, c_int, c_uint, c_void};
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

/// A reference to an immutable HarfBuzz face, which any number of threads can read at once: an `hb_face_t`.
#[repr(transparent)]
pub struct HarfBuzzFace(NonNull<c_void>);

impl Drop for HarfBuzzFace {
    fn drop(&mut self) {
        // SAFETY: This owns the reference that it releases.
        unsafe { harfbuzz::hb_face_destroy(self.as_ptr()) };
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
    pub(crate) unsafe fn adopt(face: *mut HbFace) -> Self {
        Self(NonNull::new(face.cast()).expect("HarfBuzz gives an empty face rather than null"))
    }

    /// The face index. The upper 16 bits select a named instance, counting from 1.
    pub(crate) fn index(&self) -> u32 {
        // SAFETY: See above.
        unsafe { harfbuzz::hb_face_get_index(self.as_ptr()) }
    }

    pub(crate) fn table(&self, tag: u32) -> FontTable {
        // SAFETY: See above.
        let blob = unsafe { Blob::adopt(harfbuzz::hb_face_reference_blob(self.as_ptr())) };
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
    pub(crate) fn has_table(&self, tag: u32) -> bool {
        let face = self.as_ptr();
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

    /// How many palettes the CPAL table of the face has.
    pub(crate) fn color_palette_count(&self) -> u32 {
        // SAFETY: See above.
        unsafe { harfbuzz::hb_ot_color_palette_get_count(self.as_ptr()) }
    }

    /// The first palette of the face that has a flag, which says what backgrounds the palette is usable with.
    pub(crate) fn first_color_palette_with(&self, flag: u32) -> Option<u16> {
        // SAFETY: See above.
        let flags = |index| unsafe { harfbuzz::hb_ot_color_palette_get_flags(self.as_ptr(), index) };
        (0..self.color_palette_count())
            .find(|&index| flags(index) & flag != 0)
            .map(|index| index as u16)
    }

    /// An immutable font of the face. The slant is that of a synthetic oblique, or 0.
    pub(crate) fn font(&self, pixel_size: f32, variations: &[FfiVariationAxis], synthetic_slant: f32) -> HarfBuzzFont {
        // NB: The conversion stops at the ends of the range, and makes a NaN 0.
        let scale = (f64::from(pixel_size) * f64::from(TEXT_SHAPING_RESOLUTION)) as c_int;
        let variations: Vec<_> = variations
            .iter()
            .map(|axis| HbVariation {
                tag: tag(axis.tag),
                value: axis.value,
            })
            .collect();
        // SAFETY: See above. Nothing else has the font yet.
        unsafe {
            let font = HarfBuzzFont::adopt(harfbuzz::hb_font_create(self.as_ptr()));
            harfbuzz::hb_font_set_scale(font.as_ptr(), scale, scale);
            // HarfBuzz uses ptem for AAT 'trak' table lookup; use CSS pixels instead of physical points here.
            harfbuzz::hb_font_set_ptem(font.as_ptr(), pixel_size);
            if !variations.is_empty() {
                harfbuzz::hb_font_set_variations(font.as_ptr(), variations.as_ptr(), variations.len() as c_uint);
            }
            if synthetic_slant != 0.0 {
                harfbuzz::hb_font_set_synthetic_slant(font.as_ptr(), synthetic_slant);
            }
            harfbuzz::hb_font_make_immutable(font.as_ptr());
            font
        }
    }

    pub(crate) fn as_ptr(&self) -> *mut HbFace {
        self.0.as_ptr().cast()
    }

    fn reference_table(&self, tag: u32) -> Blob {
        // SAFETY: See above.
        unsafe { Blob::adopt(harfbuzz::hb_face_reference_table(self.as_ptr(), tag)) }
    }

    fn name_entries(&self) -> &[HbOtNameEntry] {
        let mut entry_count = 0;
        // SAFETY: See above.
        unsafe {
            let entries = harfbuzz::hb_ot_name_list_names(self.as_ptr(), &raw mut entry_count);
            ak::slice_from_raw_parts(entries, entry_count as usize)
        }
    }

    #[cfg(any(feature = "core-text", test))]
    pub(crate) fn family_names(&self) -> impl Iterator<Item = Vec<u16>> {
        self.name_entries()
            .iter()
            .filter(|entry| {
                matches!(
                    entry.name_id,
                    harfbuzz::OT_NAME_ID_FONT_FAMILY
                        | harfbuzz::OT_NAME_ID_TYPOGRAPHIC_FAMILY
                        | harfbuzz::OT_NAME_ID_WWS_FAMILY
                ) && !entry.language.is_null()
            })
            .filter_map(|entry| self.name_of_entry(entry))
    }

    /// A name of the face from its name table, in US English, or else in the first language that the face has it in.
    pub(crate) fn name(&self, name_id: u32) -> Option<Vec<u16>> {
        let entries = self.name_entries();
        // SAFETY: See above. HarfBuzz keeps every language that it gives.
        let language = |tag: &CStr| unsafe { harfbuzz::hb_language_from_string(tag.as_ptr().cast(), -1) };
        let english = [language(c"en"), language(c"en-us")];
        let has_name = |entry: &&HbOtNameEntry| entry.name_id == name_id && !entry.language.is_null();
        let entry = entries
            .iter()
            .filter(has_name)
            .find(|entry| english.contains(&entry.language))
            .or_else(|| entries.iter().find(has_name))?;
        self.name_of_entry(entry)
    }

    fn name_of_entry(&self, entry: &HbOtNameEntry) -> Option<Vec<u16>> {
        let face = self.as_ptr();
        let HbOtNameEntry { name_id, language, .. } = *entry;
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

    pub(crate) fn axis_infos(&self) -> Vec<HbOtVarAxisInfo> {
        // SAFETY: See above.
        unsafe {
            let mut axis_count = harfbuzz::hb_ot_var_get_axis_count(self.as_ptr());
            let mut infos = vec![HbOtVarAxisInfo::default(); axis_count as usize];
            harfbuzz::hb_ot_var_get_axis_infos(self.as_ptr(), 0, &raw mut axis_count, infos.as_mut_ptr());
            infos.truncate(axis_count as usize);
            infos
        }
    }

    /// The coordinates of a named instance, counted from 0, or None if the face has no such instance.
    pub(crate) fn named_instance_coordinates(&self, instance: u32, axis_count: usize) -> Option<Vec<f32>> {
        let mut coordinates = vec![0.0; axis_count];
        let mut coordinate_count = axis_count as c_uint;
        // SAFETY: See above.
        let count = unsafe {
            harfbuzz::hb_ot_var_named_instance_get_design_coords(
                self.as_ptr(),
                instance,
                &raw mut coordinate_count,
                coordinates.as_mut_ptr(),
            )
        };
        (count as usize == axis_count).then_some(coordinates)
    }

    /// How many named instances the face lists.
    pub(crate) fn listed_instance_count(&self) -> u32 {
        // SAFETY: See above.
        unsafe { harfbuzz::hb_ot_var_get_named_instance_count(self.as_ptr()) }
    }

    /// The number of named instances that the upper 16 bits of a face index can select. If no instance of a face has the
    /// default coordinates, FreeType adds an instance with them after the others. It gives a face with only CFF outlines
    /// no named instances.
    ///
    /// https://learn.microsoft.com/en-us/typography/opentype/spec/fvar#instancerecord
    pub(crate) fn named_instance_count(&self) -> u32 {
        let has_table = |name| self.has_table(tag(name));
        if has_table(*b"CFF ") && !has_table(*b"glyf") && !has_table(*b"CFF2") {
            return 0;
        }
        let axes = self.axis_infos();
        if axes.is_empty() {
            return 0;
        }

        let instance_count = self.listed_instance_count();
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
pub(crate) fn read_family(face: &HarfBuzzFace) -> Option<Vec<u16>> {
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
pub(crate) fn has_windows_symbol_encoding(cmap: TableReader) -> bool {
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FfiFaceStyle {
    pub weight: u16,
    pub width: u16,
    pub slope: u8,
}

pub(crate) fn read_declared_style(head: TableReader, os2: TableReader) -> FfiFaceStyle {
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
pub(crate) fn read_vertical_metrics(face: &HarfBuzzFace, os2: TableReader) -> FfiFaceVerticalMetrics {
    // A new font has the scale of the face, so positions are in font units.
    // SAFETY: The face is live, and the font is this function's own.
    let font = unsafe {
        let font = HarfBuzzFont::adopt(harfbuzz::hb_font_create(face.as_ptr()));
        harfbuzz::hb_font_set_var_coords_normalized(font.as_ptr(), ptr::null(), 0);
        font
    };
    let mut metrics = FfiFaceVerticalMetrics {
        ascender: font.metric_with_fallback(harfbuzz::OT_METRICS_TAG_HORIZONTAL_ASCENDER),
        descender: font.metric_with_fallback(harfbuzz::OT_METRICS_TAG_HORIZONTAL_DESCENDER),
        line_gap: font
            .metric(harfbuzz::OT_METRICS_TAG_HORIZONTAL_LINE_GAP)
            .unwrap_or_default(),
        x_height: font.metric(harfbuzz::OT_METRICS_TAG_X_HEIGHT).unwrap_or_default(),
    };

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

pub(crate) struct VariationAxis {
    pub(crate) tag: u32,
    minimum: f32,
    /// The default value, or the value of the named instance that the face index selects.
    face_value: f32,
    maximum: f32,
}

/// https://learn.microsoft.com/en-us/typography/opentype/spec/fvar
pub(crate) fn read_axes(face: &HarfBuzzFace) -> Box<[VariationAxis]> {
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

pub(crate) fn style_for_variations(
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
            .rfind(|variation| tag(variation.tag) == axis.tag)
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
pub(crate) fn read_bounding_box(face: &HarfBuzzFace, units_per_em: u16) -> BoundingBoxInFontUnits {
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

/// # Safety
/// The data must outlive the blob and the faces of it.
unsafe fn reference_data(data: &[u8]) -> Blob {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        Blob::adopt(harfbuzz::hb_blob_create(
            data.as_ptr().cast(),
            data.len() as c_uint,
            harfbuzz::MEMORY_MODE_READONLY,
            ptr::null_mut(),
            None,
        ))
    }
}

/// The face of font data that FreeType loads as an SFNT font and that HarfBuzz reads. `sfnt::validate_face`
/// has the rules by which FreeType loads the tables of a face, and HarfBuzz tells which faces and named instances it
/// reads. The upper 16 bits of the index select a named instance, from 1.
pub(crate) fn load(data: &'static [u8], index: u32) -> Result<HarfBuzzFace, &'static str> {
    let face_index = index & 0xFFFF;
    sfnt::validate_face(data, face_index)?;

    // SAFETY: The blob reads `data`, which lives forever. Data that is not too large for
    //         `sfnt::validate_face` has a length that a `c_uint` holds.
    let face = unsafe {
        let blob = reference_data(data);
        if face_index >= harfbuzz::hb_face_count(blob.0.as_ptr()) {
            return Err("Font data has no face that HarfBuzz can read");
        }
        HarfBuzzFace::adopt(harfbuzz::hb_face_create(blob.0.as_ptr(), index))
    };
    if (index >> 16) > face.named_instance_count() {
        return Err("Font face has no such named instance");
    }
    Ok(face)
}

/// The faces of font data as HarfBuzz reads them, without the rules by which `load` refuses some.
#[cfg(any(feature = "core-text", test))]
pub(crate) struct FacesOfData<'a> {
    blob: Blob,
    _data: std::marker::PhantomData<&'a [u8]>,
}

#[cfg(any(feature = "core-text", test))]
impl<'a> FacesOfData<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self {
            // SAFETY: This borrows the data, and lends its faces only during a call.
            blob: unsafe { reference_data(data) },
            _data: std::marker::PhantomData,
        }
    }

    pub(crate) fn count(&self) -> u32 {
        // SAFETY: The blob is live.
        unsafe { harfbuzz::hb_face_count(self.blob.0.as_ptr()) }
    }

    /// Calls `read` with a face. The upper 16 bits of the index select a named instance, from 1.
    pub(crate) fn read<T>(&self, index: u32, read: impl FnOnce(&HarfBuzzFace) -> T) -> T {
        // SAFETY: The blob is live, and this has the only reference to the face.
        read(&unsafe { HarfBuzzFace::adopt(harfbuzz::hb_face_create(self.blob.0.as_ptr(), index)) })
    }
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
        let variation = |tag: &[u8; 4], value| FfiVariationAxis { tag: *tag, value };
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
                    variation(b"wght", 200.0),
                    variation(b"wght", 1000.0),
                    variation(b"wdth", 80.0),
                    variation(b"slnt", -5.0),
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
