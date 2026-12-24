/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The gain map that a JPEG can carry as a second image after its primary one.

use crate::ffi::{bytes_from_raw, catch_panic_or};
use crate::tiff::Tiff;
use ak::math;
use libxml_rust::tape::{NONE, kind};

const APP1: u8 = 0xe1;
const APP2: u8 = 0xe2;

const MPF_IDENTIFIER: &[u8] = b"MPF\0";
const ISO_IDENTIFIER: &[u8] = b"urn:iso:std:iso:ts:21496:-1\0";
const XMP_IDENTIFIER: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const GAIN_MAP_NAMESPACE: &[u8] = b"http://ns.adobe.com/hdr-gain-map/1.0/";
const RDF_NAMESPACE: &[u8] = b"http://www.w3.org/1999/02/22-rdf-syntax-ns#";

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GainMapMetadata {
    // The gain bounds and headrooms are base-2 logarithms.
    pub gain_map_min: [f32; 3],
    pub gain_map_max: [f32; 3],
    pub gamma: [f32; 3],
    pub base_offset: [f32; 3],
    pub alternate_offset: [f32; 3],
    pub base_hdr_headroom: f32,
    pub alternate_hdr_headroom: f32,
    pub use_base_color_space: bool,
}

impl GainMapMetadata {
    fn is_valid(&self) -> bool {
        let is_valid_log2 = |value: f32| math::exp2(value).is_finite() && math::exp2(value) > 0.0;
        self.base_hdr_headroom >= 0.0
            && self.alternate_hdr_headroom >= 0.0
            && is_valid_log2(self.base_hdr_headroom)
            && is_valid_log2(self.alternate_hdr_headroom)
            && math::exp2(self.base_hdr_headroom) != math::exp2(self.alternate_hdr_headroom)
            && (0..3).all(|channel| {
                is_valid_log2(self.gain_map_min[channel])
                    && is_valid_log2(self.gain_map_max[channel])
                    && self.gain_map_min[channel] <= self.gain_map_max[channel]
                    && self.gamma[channel].is_finite()
                    && self.gamma[channel] > 0.0
                    && self.gamma[channel].recip().is_finite()
                    && self.base_offset[channel].is_finite()
                    && self.alternate_offset[channel].is_finite()
            })
    }
}

pub struct EncodedGainMap<'a> {
    pub jpeg: &'a [u8],
    pub metadata: GainMapMetadata,
}

/// What follows the identifier in the first marker of the type that starts with it.
fn find_marker<'a>(jpeg: &'a [u8], marker: u8, identifier: &[u8]) -> Option<&'a [u8]> {
    const START_OF_SCAN: u8 = 0xda;
    const END_OF_IMAGE: u8 = 0xd9;

    let mut rest = jpeg.strip_prefix(b"\xff\xd8")?;
    while let Some(after_prefix) = rest.strip_prefix(b"\xff") {
        let fill_byte_count = after_prefix.iter().position(|&byte| byte != 0xff)?;
        let (&[marker_type], segment) = after_prefix[fill_byte_count..].split_first_chunk()?;
        if matches!(marker_type, START_OF_SCAN | END_OF_IMAGE) {
            return None;
        }
        // The length counts its own two bytes.
        let length = u16::from_be_bytes(*segment.first_chunk()?) as usize;
        let payload = segment.get(2..length)?;
        if marker_type == marker
            && let Some(payload) = payload.strip_prefix(identifier)
        {
            return Some(payload);
        }
        rest = &segment[length..];
    }
    None
}

/// Where a part of the file starts in it.
fn offset_in(file: &[u8], part: &[u8]) -> usize {
    part.as_ptr().addr() - file.as_ptr().addr()
}

/// The second image that the index of a multi-picture file names.
fn find_second_image(jpeg: &[u8]) -> Option<&[u8]> {
    const MP_ENTRY: u16 = 0xb002;
    const UNDEFINED: u16 = 7;
    const MP_ENTRY_SIZE: usize = 16;

    let index = find_marker(jpeg, APP2, MPF_IDENTIFIER)?;
    let tiff = Tiff::new(index)?;
    let entry = tiff.find_entry(tiff.main_directory()?, MP_ENTRY)?;
    let count = tiff.read_u32(entry + 4)? as usize;
    if tiff.read_u16(entry + 2)? != UNDEFINED || count < 2 * MP_ENTRY_SIZE || !count.is_multiple_of(MP_ENTRY_SIZE) {
        return None;
    }
    let offset = tiff.read_u32(entry + 8)? as usize;
    index.get(offset..offset + count)?;

    let second_entry = offset + MP_ENTRY_SIZE;
    let image_size = tiff.read_u32(second_entry + 4)? as usize;
    // Images are found relative to the index.
    let image_offset = tiff.read_u32(second_entry + 8)? as usize;
    if image_offset < index.len() || image_size == 0 {
        return None;
    }
    jpeg.get(offset_in(jpeg, index) + image_offset..)?.get(..image_size)
}

struct BigEndianReader<'a>(&'a [u8]);

impl BigEndianReader<'_> {
    fn read<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (bytes, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*bytes)
    }

    fn read_u16(&mut self) -> Option<u16> {
        self.read().map(u16::from_be_bytes)
    }

    fn read_u32(&mut self) -> Option<u32> {
        self.read().map(u32::from_be_bytes)
    }
}

/// Reads the metadata of ISO 21496-1.
fn read_iso_metadata(payload: &[u8]) -> Option<GainMapMetadata> {
    const IS_MULTICHANNEL: u8 = 1 << 0;
    const USES_BASE_COLOR_SPACE: u8 = 1 << 1;
    const HAS_COMMON_DENOMINATOR: u8 = 1 << 3;

    let mut reader = BigEndianReader(payload);
    let minimum_version = reader.read_u16()?;
    let _writer_version = reader.read_u16()?;
    if minimum_version != 0 {
        return None;
    }
    let [flags] = reader.read()?;
    let common_denominator = if flags & HAS_COMMON_DENOMINATOR != 0 {
        Some(reader.read_u32()?)
    } else {
        None
    };
    let mut read_numerator_and_denominator = || {
        let numerator = reader.read_u32()?;
        let denominator = match common_denominator {
            Some(denominator) => denominator,
            None => reader.read_u32()?,
        };
        (denominator != 0).then_some((numerator, f64::from(denominator)))
    };
    let mut read_fraction = |is_signed: bool| {
        let (numerator, denominator) = read_numerator_and_denominator()?;
        let numerator = if is_signed {
            f64::from(numerator.cast_signed())
        } else {
            f64::from(numerator)
        };
        Some((numerator / denominator) as f32)
    };

    let mut metadata = GainMapMetadata {
        use_base_color_space: flags & USES_BASE_COLOR_SPACE != 0,
        base_hdr_headroom: read_fraction(false)?,
        alternate_hdr_headroom: read_fraction(false)?,
        ..Default::default()
    };
    let is_multichannel = flags & IS_MULTICHANNEL != 0;
    for channel in 0..if is_multichannel { 3 } else { 1 } {
        metadata.gain_map_min[channel] = read_fraction(true)?;
        metadata.gain_map_max[channel] = read_fraction(true)?;
        metadata.gamma[channel] = read_fraction(false)?;
        metadata.base_offset[channel] = read_fraction(true)?;
        metadata.alternate_offset[channel] = read_fraction(true)?;
    }
    if !is_multichannel {
        for values in [
            &mut metadata.gain_map_min,
            &mut metadata.gain_map_max,
            &mut metadata.gamma,
            &mut metadata.base_offset,
            &mut metadata.alternate_offset,
        ] {
            *values = [values[0]; 3];
        }
    }
    Some(metadata)
}

struct XmpAttribute {
    namespace: Vec<u8>,
    name: Vec<u8>,
    value: String,
}

struct XmpElement {
    parent: Option<usize>,
    namespace: Vec<u8>,
    name: Vec<u8>,
    attributes: Vec<XmpAttribute>,
    text: String,
}

/// The elements of an XMP packet, in document order.
struct Xmp(Vec<XmpElement>);

impl Xmp {
    fn parse(source: &[u8]) -> Option<Self> {
        let document = libxml_rust::parse(source, libxml_rust::Options::default());
        if !document.errors.is_empty() {
            return None;
        }
        let storage = document.storage(source);
        let namespace_of = |id: u32| {
            if id == NONE {
                Vec::new()
            } else {
                document.names.bytes(id, storage).to_vec()
            }
        };
        let local_name_of = |id: u32| {
            let local_name = document.names.get(id).local;
            document.names.bytes(local_name, storage).to_vec()
        };
        let string_at = |offset: u32, length: u32| String::from_utf8_lossy(storage.get(offset, length)).into_owned();

        let mut elements: Vec<XmpElement> = Vec::new();
        let mut open_elements = Vec::new();
        for index in 0..document.tape.len() {
            let (row_kind, a, b) = document.tape.row(index);
            match row_kind & kind::MASK {
                kind::START => {
                    elements.push(XmpElement {
                        parent: open_elements.last().copied(),
                        namespace: namespace_of(b),
                        name: local_name_of(a),
                        attributes: Vec::new(),
                        text: String::new(),
                    });
                    open_elements.push(elements.len() - 1);
                }
                kind::ATTR => {
                    let (_, value_offset, value_length) = document.tape.row(index + 1);
                    elements.last_mut()?.attributes.push(XmpAttribute {
                        namespace: namespace_of(b),
                        name: local_name_of(a),
                        value: string_at(value_offset, value_length),
                    });
                }
                kind::END => {
                    open_elements.pop();
                }
                kind::TEXT | kind::CDATA => {
                    if let Some(&element) = open_elements.last() {
                        elements[element].text.push_str(&string_at(a, b));
                    }
                }
                kind::DOCTYPE => return None,
                _ => {}
            }
        }
        Some(Self(elements))
    }

    fn is(&self, element: usize, namespace: &[u8], name: &[u8]) -> bool {
        self.0[element].namespace == namespace && self.0[element].name == name
    }

    fn children<'a>(
        &'a self,
        parent: Option<usize>,
        namespace: &'a [u8],
        name: &'a [u8],
    ) -> impl Iterator<Item = usize> + 'a {
        (0..self.0.len()).filter(move |&element| self.0[element].parent == parent && self.is(element, namespace, name))
    }

    /// The property of a description for each channel, which it has as an attribute, an element, or a sequence in one.
    /// A malformed sequence gives empty values.
    fn property(&self, description: usize, name: &str) -> Option<[&str; 3]> {
        let name = name.as_bytes();
        let attribute = self.0[description]
            .attributes
            .iter()
            .find(|attribute| attribute.namespace == GAIN_MAP_NAMESPACE && attribute.name == name);
        if let Some(attribute) = attribute {
            return Some([attribute.value.trim(); 3]);
        }

        let property = self.children(Some(description), GAIN_MAP_NAMESPACE, name).next()?;
        let Some(sequence) = self.children(Some(property), RDF_NAMESPACE, b"Seq").next() else {
            return Some([self.0[property].text.trim(); 3]);
        };
        let items: Vec<&str> = self
            .children(Some(sequence), RDF_NAMESPACE, b"li")
            .map(|item| self.0[item].text.trim())
            .collect();
        Some(match items[..] {
            [value] => [value; 3],
            [red, green, blue] => [red, green, blue],
            _ => [""; 3],
        })
    }

    /// The description that holds the properties of a gain map.
    fn gain_map_description(&self) -> Option<usize> {
        let root = self.0.iter().position(|element| element.parent.is_none())?;
        let rdf = if self.is(root, RDF_NAMESPACE, b"RDF") {
            root
        } else {
            self.children(Some(root), RDF_NAMESPACE, b"RDF").next()?
        };
        self.children(Some(rdf), RDF_NAMESPACE, b"Description")
            .find(|&description| {
                self.property(description, "Version")
                    .is_some_and(|[version, ..]| version == "1.0")
            })
    }
}

/// Reads the metadata of the hdrgm XMP namespace.
fn read_xmp_metadata(xmp: &Xmp) -> Option<GainMapMetadata> {
    let description = xmp.gain_map_description()?;
    let read_property = |name: &str, default_value: Option<f32>| -> Option<[f32; 3]> {
        let Some([red, green, blue]) = xmp.property(description, name) else {
            return default_value.map(|value| [value; 3]);
        };
        Some([red.parse().ok()?, green.parse().ok()?, blue.parse().ok()?])
    };

    let base_is_hdr = match xmp.property(description, "BaseRenditionIsHDR") {
        None => false,
        Some([value, ..]) if value.eq_ignore_ascii_case("False") => false,
        Some([value, ..]) if value.eq_ignore_ascii_case("True") => true,
        Some(_) => return None,
    };
    let [minimum_headroom, ..] = read_property("HDRCapacityMin", Some(0.0))?;
    let [maximum_headroom, ..] = read_property("HDRCapacityMax", None)?;
    let sdr_offset = read_property("OffsetSDR", Some(1.0 / 64.0))?;
    let hdr_offset = read_property("OffsetHDR", Some(1.0 / 64.0))?;
    if maximum_headroom <= minimum_headroom || sdr_offset.iter().chain(&hdr_offset).any(|&offset| offset < 0.0) {
        return None;
    }

    let mut metadata = GainMapMetadata {
        gain_map_min: read_property("GainMapMin", Some(0.0))?,
        gain_map_max: read_property("GainMapMax", None)?,
        gamma: read_property("Gamma", Some(1.0))?,
        base_offset: sdr_offset,
        alternate_offset: hdr_offset,
        base_hdr_headroom: minimum_headroom,
        alternate_hdr_headroom: maximum_headroom,
        use_base_color_space: true,
    };
    if base_is_hdr {
        std::mem::swap(&mut metadata.base_offset, &mut metadata.alternate_offset);
        std::mem::swap(&mut metadata.base_hdr_headroom, &mut metadata.alternate_hdr_headroom);
    }
    Some(metadata)
}

pub fn find_gain_map(jpeg: &[u8]) -> Option<EncodedGainMap<'_>> {
    let second_image = find_second_image(jpeg)?;
    let metadata = if let Some(iso_metadata) = find_marker(second_image, APP2, ISO_IDENTIFIER) {
        read_iso_metadata(iso_metadata)?
    } else {
        // The primary image says that the second one is a gain map, which describes itself.
        Xmp::parse(find_marker(jpeg, APP1, XMP_IDENTIFIER)?)?.gain_map_description()?;
        read_xmp_metadata(&Xmp::parse(find_marker(second_image, APP1, XMP_IDENTIFIER)?)?)?
    };
    metadata.is_valid().then_some(EncodedGainMap {
        jpeg: second_image,
        metadata,
    })
}

/// Finds the JPEG that holds the pixels of the gain map of a JPEG, and answers whether it has one.
///
/// # Safety
/// - `jpeg` must be valid for `jpeg_len` bytes.
/// - The other pointers must be valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jpeg_rust_find_gain_map(
    jpeg: *const u8,
    jpeg_len: usize,
    gain_map_offset: *mut usize,
    gain_map_len: *mut usize,
    metadata: *mut GainMapMetadata,
) -> bool {
    catch_panic_or(false, || {
        // SAFETY: The caller guarantees that the pointer is valid.
        let Some(jpeg) = (unsafe { bytes_from_raw(jpeg, jpeg_len) }) else {
            return false;
        };
        let Some(gain_map) = find_gain_map(jpeg) else {
            return false;
        };
        // SAFETY: The caller guarantees that the pointers are valid.
        unsafe {
            *gain_map_offset = offset_in(jpeg, gain_map.jpeg);
            *gain_map_len = gain_map.jpeg.len();
            *metadata = gain_map.metadata;
        }
        true
    })
}
