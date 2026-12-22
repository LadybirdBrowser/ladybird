/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CoreText gives some typefaces without their font data: the system UI fonts, and the installed fonts whose data CoreText
//! cannot load back. HarfBuzz reads their tables through CoreText. This also makes the CoreText fonts of font data.

use super::core_text::*;
use super::core_text_rules::{
    Coordinate, coordinates_of_named_instance, named_instance_with_variation, with_coordinates,
};
use super::font_data::FontData;
use super::matcher::PlatformFontName;
use super::service::OT_NAME_ID_POSTSCRIPT_NAME;
use crate::face::{FacesOfData, FfiFaceStyle, HarfBuzzFace};
use crate::font::FfiVariationAxis;
use crate::geometry::FloatPoint;
use crate::harfbuzz;
use crate::path::geometry::PathGeometry;
use crate::typeface::{
    FfiSystemFontIdentifier, FontDataBacking, PlatformFont, PlatformFontIdentity, SystemUiFontKind, Typeface,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::ptr::{self, NonNull};
use std::sync::{Arc, LazyLock, Mutex};

struct CoreTextFont {
    font: Owned<CTFont>,
    identity: PlatformFontIdentity,
}

impl PlatformFont for CoreTextFont {
    fn identity(&self) -> &PlatformFontIdentity {
        &self.identity
    }

    fn as_raw(&self) -> *const c_void {
        ptr::from_ref::<CTFont>(&self.font).cast()
    }

    fn visit_glyph_outlines(
        &self,
        pixel_size: f32,
        variations: &[FfiVariationAxis],
        glyph_ids: &[u16],
        visit: &mut dyn FnMut(u16, &PathGeometry),
    ) -> bool {
        let Some(font) = font_with_variations(&self.font, pixel_size.into(), variations) else {
            return false;
        };
        let mut outline = PathGeometry::new();
        for &glyph_id in glyph_ids {
            outline.clear();
            if let Some(path) = CTFontCreatePathForGlyph(&font, glyph_id, None) {
                for_each_element(&path, |element| append_element(&mut outline, element));
            }
            visit(glyph_id, &outline);
        }
        true
    }
}

fn append_element(outline: &mut PathGeometry, element: &CGPathElement) {
    // CoreText gives points in pixels with y up.
    let point = |index: usize| {
        // SAFETY: Each type of element below is asked only for as many points as it has.
        let point = unsafe { &*element.points.add(index) };
        FloatPoint {
            x: point.x as f32,
            y: 0.0 - point.y as f32,
        }
    };
    match element.element_type {
        CG_PATH_ELEMENT_MOVE_TO_POINT => outline.contour_move_to(point(0)),
        CG_PATH_ELEMENT_ADD_LINE_TO_POINT => outline.contour_line_to(point(0)),
        CG_PATH_ELEMENT_ADD_QUAD_CURVE_TO_POINT => outline.contour_quad_to(point(0), point(1)),
        CG_PATH_ELEMENT_ADD_CURVE_TO_POINT => outline.contour_cubic_to(point(0), point(1), point(2)),
        CG_PATH_ELEMENT_CLOSE_SUBPATH => outline.contour_close(),
        _ => {}
    }
}

/// A copy of a CoreText font at a size, with these coordinates on top of the variation of the font. Without
/// coordinates, the copy keeps the variation of the font. None if CoreText does not make the copy.
fn font_with_variations(font: &CTFont, size: f64, coordinates: &[FfiVariationAxis]) -> Option<Owned<CTFont>> {
    // A variation attribute can reset the axes that it leaves out. So the copy starts from the variation of the font,
    // and a copy without coordinates gets no variation attribute.
    if coordinates.is_empty() {
        return CTFontCreateCopyWithAttributes(font, size, None, None);
    }
    let numbers: Vec<_> = with_coordinates(variation_of(font).unwrap_or_default(), coordinates)
        .into_iter()
        .filter_map(|Coordinate { tag, value }| Some((integer(tag)?, double(value)?)))
        .collect();
    let entries: Vec<_> = numbers
        .iter()
        .map(|(tag, value)| (tag.as_object(), value.as_object()))
        .collect();
    let variation = dictionary(&entries)?;
    let attributes = dictionary(&[(kCTFontVariationAttribute.as_object(), variation.as_object())])?;
    let descriptor = CTFontDescriptorCreateWithAttributes(&attributes)?;
    CTFontCreateCopyWithAttributes(font, size, None, Some(&descriptor))
}

/// NB: These are the CoreText string values behind the public AppKit NSFontDescriptorSystemDesign constants.
///     Keeping them here avoids calling Objective-C.
fn core_text_ui_font_design(kind: SystemUiFontKind) -> &'static str {
    match kind {
        SystemUiFontKind::System => "NSCTFontUIFontDesignDefault",
        SystemUiFontKind::Serif => "NSCTFontUIFontDesignSerif",
        SystemUiFontKind::Monospace => "NSCTFontUIFontDesignMonospaced",
        SystemUiFontKind::Rounded => "NSCTFontUIFontDesignRounded",
    }
}

fn system_ui_font_descriptor(kind: SystemUiFontKind, slope: u8) -> Option<Owned<CTFontDescriptor>> {
    let slant = double(if slope == 0 { 0.0 } else { 1.0 })?;
    let design_trait = string_from_utf8("NSCTFontUIFontDesignTrait")?;
    let design = string_from_utf8(core_text_ui_font_design(kind))?;
    let traits = dictionary(&[
        (kCTFontSlantTrait.as_object(), slant.as_object()),
        (design_trait.as_object(), design.as_object()),
    ])?;
    let attributes = dictionary(&[(kCTFontTraitsAttribute.as_object(), traits.as_object())])?;
    CTFontDescriptorCreateWithAttributes(&attributes)
}

/// The font is made at size 0, which CoreText takes as its default size. Every process makes the same font, and a font
/// of the typeface applies its own size and variations.
fn system_ui_font(kind: SystemUiFontKind, slope: u8) -> Option<Owned<CTFont>> {
    let base_font = CTFontCreateUIFontForLanguage(K_CT_FONT_UI_FONT_SYSTEM, 0.0, None)?;
    let descriptor = system_ui_font_descriptor(kind, slope)?;
    CTFontCreateCopyWithAttributes(&base_font, 0.0, None, Some(&descriptor))
        .or_else(|| CTFontCreateWithFontDescriptor(&descriptor, 0.0, None))
}

/// The face that reads the tables of a font through CoreText.
fn face_of(font: &CTFont) -> Option<HarfBuzzFace> {
    let graphics_font = graphics_font_of(font)?;
    // SAFETY: The face is this function's own, and keeps the font that it reads.
    Some(unsafe { HarfBuzzFace::adopt(hb_coretext_face_create(&graphics_font)) })
}

/// The system UI font of a design, which answers with the style that it was asked for. A style always gives the same
/// typeface.
pub(super) fn system_ui_typeface(kind: SystemUiFontKind, style: FfiFaceStyle) -> Option<Arc<Typeface>> {
    type Typefaces = HashMap<(SystemUiFontKind, FfiFaceStyle), Arc<Typeface>>;
    static SYSTEM_UI_TYPEFACES: LazyLock<Mutex<Typefaces>> = LazyLock::new(Mutex::default);

    let mut typefaces = SYSTEM_UI_TYPEFACES.lock().expect("nothing panics with the typefaces");
    if let Some(typeface) = typefaces.get(&(kind, style)) {
        return Some(typeface.clone());
    }
    let font = system_ui_font(kind, style.slope)?;
    let face = face_of(&font)?;
    let identity = PlatformFontIdentity::SystemUi(kind);
    // One variable face of a system UI font serves every style, so the typeface answers with the style that it was
    // asked for.
    let typeface = Typeface::of_platform_font(Arc::new(CoreTextFont { font, identity }), face, Some(style), None);
    typefaces.insert((kind, style), typeface.clone());
    Some(typeface)
}

/// The installed font that has this PostScript name.
fn font_by_name(postscript_name: &CFString) -> Option<Owned<CTFont>> {
    let font = CTFontCreateWithName(postscript_name, 0.0, None)?;
    // CoreText gives another font for a name that it does not know.
    let found_name = CTFontCopyPostScriptName(&font)?;
    (code_units_of(&found_name) == code_units_of(postscript_name)).then_some(font)
}

pub(super) fn open_platform_font(
    name: &PlatformFontName,
    system_font_identifier: Option<FfiSystemFontIdentifier>,
) -> Option<Arc<Typeface>> {
    let font = font_by_name(&*string_from_utf8(&name.0)?)?;
    let face = face_of(&font)?;
    // A font that CoreText opens by the PostScript name of a named instance has the coordinates of that instance. The
    // upper 16 bits of the face index select the instance, so the fonts and the description of the face start from
    // the same coordinates as CoreText.
    if let Some(variation) = variation_of(&font)
        && let Some(instance) = named_instance_with_variation(&face, &variation)
    {
        // SAFETY: Nothing else has the face yet.
        unsafe { harfbuzz::hb_face_set_index(face.as_ptr(), (instance + 1) << 16) };
    }
    let identity = PlatformFontIdentity::PostScriptName(name.0.clone());
    Some(Typeface::of_platform_font(
        Arc::new(CoreTextFont { font, identity }),
        face,
        None,
        system_font_identifier,
    ))
}

/// Font data for CoreText that keeps its backing for as long as CoreText uses the data.
///
/// # Safety
/// The backing must keep the bytes alive.
unsafe fn core_text_data(backing: &FontDataBacking, bytes: &[u8]) -> Option<Owned<CFData>> {
    /// # Safety
    /// `info` must be a live `Gfx::Typeface::FontDataBacking`.
    unsafe fn borrow(info: *const c_void) -> ManuallyDrop<FontDataBacking> {
        ManuallyDrop::new(FontDataBacking(
            NonNull::new(info.cast_mut()).expect("data has a backing"),
        ))
    }
    extern "C" fn reference(info: *const c_void) -> *const c_void {
        // SAFETY: CoreFoundation gives the backing below.
        std::mem::forget(FontDataBacking::clone(&*unsafe { borrow(info) }));
        info
    }
    extern "C" fn release(info: *const c_void) {
        // SAFETY: CoreFoundation gives the backing below, and gives up a reference that it took.
        drop(ManuallyDrop::into_inner(unsafe { borrow(info) }));
    }
    // SAFETY: Guaranteed by the caller.
    unsafe { data_kept_by(bytes, backing.0, reference, release) }
}

/// CoreText also lists the named instances of the faces, so the PostScript name of the face finds its descriptor, and
/// the position of a descriptor in the list is not a face index.
fn descriptor_of_face<'a>(descriptors: &'a CFArray, postscript_name: &[u16]) -> Option<&'a CTFontDescriptor> {
    // SAFETY: CoreText lists descriptors, and the name of a descriptor is a string.
    unsafe {
        items_of::<CTFontDescriptor>(descriptors).find(|descriptor| {
            CTFontDescriptorCopyAttribute(descriptor, kCTFontNameAttribute)
                .is_some_and(|name| code_units_of(&name.downcast::<CFString>()) == postscript_name)
        })
    }
}

/// HarfBuzz reads no more font data than this.
fn harfbuzz_reads(bytes: &[u8]) -> bool {
    u32::try_from(bytes.len()).is_ok()
}

/// The CoreText font of a face in font data. The upper 16 bits of the index select a named instance, from 1, whose
/// coordinates the font gets as a variation. CoreText keeps the backing while it uses the data. None if CoreText does
/// not load the face.
fn font_from_data(typeface: &Typeface) -> Option<Owned<CTFont>> {
    let backing = typeface.font_data_backing()?;
    let facts = typeface.facts();
    let bytes = facts.font_data.as_slice();
    if !harfbuzz_reads(bytes) {
        return None;
    }
    let postscript_name = typeface.face().name(OT_NAME_ID_POSTSCRIPT_NAME)?;
    // SAFETY: The backing keeps the font data alive.
    let data = unsafe { core_text_data(backing, bytes) }?;
    let descriptors = CTFontManagerCreateFontDescriptorsFromData(&data)?;
    let descriptor = descriptor_of_face(&descriptors, &postscript_name)?;
    let font = CTFontCreateWithFontDescriptor(descriptor, 0.0, None)?;

    // The upper 16 bits of the index select a named instance, from 1. CoreText gets its coordinates as a variation.
    let instance_font = (facts.ttc_index >> 16)
        .checked_sub(1)
        .and_then(|instance| coordinates_of_named_instance(typeface.face(), instance))
        .and_then(|coordinates| font_with_variations(&font, 0.0, &coordinates));
    Some(instance_font.unwrap_or(font))
}

/// CoreText places the bitmap glyphs of an installed font, such as Apple Color Emoji, lower than it places the same
/// glyphs of font data, whose bitmaps would then sit on the baseline. So an installed font is drawn by its name. Only
/// the font that draws the glyphs changes, which has the same glyphs as the data that shapes them.
fn installed_bitmap_font(typeface: &Typeface) -> Option<Owned<CTFont>> {
    // SAFETY: The face is live.
    if !typeface.facts().has_system_font_identifier
        || unsafe { harfbuzz::hb_ot_color_has_png(typeface.face().as_ptr()) } == 0
    {
        return None;
    }
    font_by_name(&*string(&typeface.face().name(OT_NAME_ID_POSTSCRIPT_NAME)?)?)
}

/// The `CTFontRef` that draws a typeface with font data, where Skia would not make the same one from the data. The caller
/// releases it. Null for any other typeface.
#[unsafe(no_mangle)]
pub extern "C" fn typeface_rust_create_core_text_font(typeface: &Typeface) -> *const c_void {
    installed_bitmap_font(typeface)
        // The CoreText typeface loader of Skia loads only the first face of font data.
        .or_else(|| {
            (typeface.facts().ttc_index != 0)
                .then(|| font_from_data(typeface))
                .flatten()
        })
        .map_or(ptr::null(), |font| {
            ptr::from_ref::<CTFont>(&ManuallyDrop::new(font)).cast()
        })
}

/// Which of the faces with these indices CoreText loads the way the compositor does to draw them.
pub(super) fn faces_that_core_text_loads(font_data: &FontData, ttc_indices: &[u32]) -> Vec<bool> {
    let bytes = font_data.bytes();
    // SAFETY: The backing keeps the font data alive.
    let core_text_data = || unsafe { core_text_data(font_data.backing(), bytes) };
    let mut descriptors = None;
    let mut loads = |ttc_index: u32| {
        if ttc_index == 0 {
            // The compositor makes the CoreText font of the first face from a font descriptor of all of the data.
            let descriptor = CTFontManagerCreateFontDescriptorFromData(&*core_text_data()?)?;
            return CTFontCreateWithFontDescriptor(&descriptor, 0.0, None);
        }
        if !harfbuzz_reads(bytes) {
            return None;
        }
        let postscript_name = FacesOfData::new(bytes).read(ttc_index, |face| face.name(OT_NAME_ID_POSTSCRIPT_NAME))?;
        // CoreText makes descriptors of every face in the data to find one, so the faces of a font collection share them.
        // NB: Only descriptors that exist are kept, so a face after a failed one tries again.
        if descriptors.is_none() {
            descriptors = CTFontManagerCreateFontDescriptorsFromData(&*core_text_data()?);
        }
        let descriptor = descriptor_of_face(descriptors.as_ref()?, &postscript_name)?;
        CTFontCreateWithFontDescriptor(descriptor, 0.0, None)
    };
    ttc_indices.iter().map(|&index| loads(index).is_some()).collect()
}
