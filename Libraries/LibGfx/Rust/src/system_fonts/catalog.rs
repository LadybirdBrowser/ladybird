/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The faces of the installed fonts, which the UI process lists once and every other process reads in shared memory.

use crate::face::FfiFaceStyle;
use libipc_rust::wire::{Decode, Encode};
use std::collections::{HashMap, HashSet};

const MAGIC: &[u8; 8] = b"LBFONTS\0";
const VERSION: u32 = 1;
const HEADER_SIZE: usize = 48;
const RECORD_SIZE: usize = 32;

/// Names a face of the font service, from 1. No face has the ID 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
pub(crate) struct FaceId(pub(crate) u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(u8)]
pub(crate) enum FontFileFormat {
    OpenType,
    Woff,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FontCatalogFace {
    pub(crate) face_id: FaceId,
    pub(crate) ttc_index: u32,
    pub(crate) style: FfiFaceStyle,
    pub(crate) format: FontFileFormat,
}

pub(crate) struct FontCatalogBuilder {
    generation: u64,
    faces: Vec<(Vec<u8>, FontCatalogFace)>,
    face_ids: HashSet<FaceId>,
}

#[derive(Clone, Copy)]
struct ParsedFace {
    family_offset: usize,
    family_length: usize,
    face: FontCatalogFace,
}

type CatalogData = Box<dyn AsRef<[u8]> + Send + Sync>;

pub(crate) struct FontCatalog {
    data: CatalogData,
    generation: u64,
    faces: Vec<ParsedFace>,
    face_by_id: HashMap<FaceId, usize>,
    faces_by_family: HashMap<u64, Vec<usize>>,
}

fn is_valid_face(family: &[u8], face: &FontCatalogFace) -> bool {
    let style = face.style;
    face.face_id != FaceId(0)
        && !family.is_empty()
        && std::str::from_utf8(family).is_ok()
        && (1..=1000).contains(&style.weight)
        && (1..=9).contains(&style.width)
        && style.slope <= 2
}

fn family_hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, byte| {
        (hash ^ u64::from(byte.to_ascii_lowercase())).wrapping_mul(0x100000001b3)
    })
}

fn push_u16(output: &mut Vec<u8>, value: u16) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(output: &mut Vec<u8>, value: u32) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn push_u64(output: &mut Vec<u8>, value: u64) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn read_u16(data: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        data.get(offset..offset.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        data.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn read_u64(data: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        data.get(offset..offset.checked_add(8)?)?.try_into().ok()?,
    ))
}

impl FontCatalogBuilder {
    pub(crate) fn new(generation: u64) -> Self {
        assert!(generation != 0, "a font catalog has a generation");
        Self {
            generation,
            faces: Vec::new(),
            face_ids: HashSet::new(),
        }
    }

    /// Returns false if the face is not valid, or if the catalog has a face with its ID.
    pub(crate) fn add_face(&mut self, family: &[u8], face: FontCatalogFace) -> bool {
        if !is_valid_face(family, &face) || !self.face_ids.insert(face.face_id) {
            return false;
        }
        self.faces.push((family.to_vec(), face));
        true
    }

    pub(crate) fn serialize(&self) -> Option<Vec<u8>> {
        let records_size = self.faces.len().checked_mul(RECORD_SIZE)?;
        let strings_size = self
            .faces
            .iter()
            .try_fold(0usize, |size, (family, _)| size.checked_add(family.len()))?;
        let total_size = HEADER_SIZE.checked_add(records_size)?.checked_add(strings_size)?;
        let face_count = u64::try_from(self.faces.len()).ok()?;
        let total_size_u64 = u64::try_from(total_size).ok()?;

        let mut output = Vec::with_capacity(total_size);
        output.extend_from_slice(MAGIC);
        push_u32(&mut output, VERSION);
        push_u32(&mut output, HEADER_SIZE as u32);
        push_u64(&mut output, total_size_u64);
        push_u64(&mut output, self.generation);
        push_u64(&mut output, face_count);
        push_u64(&mut output, HEADER_SIZE as u64);

        let mut family_offset = HEADER_SIZE.checked_add(records_size)?;
        for (family, face) in &self.faces {
            push_u64(&mut output, face.face_id.0);
            push_u64(&mut output, u64::try_from(family_offset).ok()?);
            push_u32(&mut output, u32::try_from(family.len()).ok()?);
            push_u32(&mut output, face.ttc_index);
            push_u16(&mut output, face.style.weight);
            push_u16(&mut output, face.style.width);
            output.push(face.style.slope);
            output.push(face.format as u8);
            push_u16(&mut output, 0);
            family_offset = family_offset.checked_add(family.len())?;
        }
        for (family, _) in &self.faces {
            output.extend_from_slice(family);
        }

        debug_assert_eq!(output.len(), total_size);
        Some(output)
    }
}

impl FontCatalog {
    /// None if the data is not a valid catalog of the generation. The data must not change any more.
    pub(crate) fn parse(catalog_data: CatalogData, expected_generation: u64) -> Option<Self> {
        let data = catalog_data.as_ref().as_ref();
        if data.len() < HEADER_SIZE || data.get(0..8)? != MAGIC {
            return None;
        }
        if read_u32(data, 8)? != VERSION || read_u32(data, 12)? as usize != HEADER_SIZE {
            return None;
        }
        if usize::try_from(read_u64(data, 16)?).ok()? != data.len() {
            return None;
        }
        let generation = read_u64(data, 24)?;
        if generation == 0 || generation != expected_generation {
            return None;
        }
        let face_count = usize::try_from(read_u64(data, 32)?).ok()?;
        let records_offset = usize::try_from(read_u64(data, 40)?).ok()?;
        if records_offset != HEADER_SIZE {
            return None;
        }
        let records_size = face_count.checked_mul(RECORD_SIZE)?;
        let strings_offset = records_offset.checked_add(records_size)?;
        if strings_offset > data.len() {
            return None;
        }

        let mut faces = Vec::with_capacity(face_count);
        let mut face_by_id = HashMap::with_capacity(face_count);
        let mut faces_by_family: HashMap<u64, Vec<usize>> = HashMap::new();

        for index in 0..face_count {
            let offset = records_offset.checked_add(index.checked_mul(RECORD_SIZE)?)?;
            let face_id = FaceId(read_u64(data, offset)?);
            let family_offset = usize::try_from(read_u64(data, offset + 8)?).ok()?;
            let family_length = usize::try_from(read_u32(data, offset + 16)?).ok()?;
            let ttc_index = read_u32(data, offset + 20)?;
            let weight = read_u16(data, offset + 24)?;
            let width = read_u16(data, offset + 26)?;
            let slope = *data.get(offset + 28)?;
            let format = match *data.get(offset + 29)? {
                0 => FontFileFormat::OpenType,
                1 => FontFileFormat::Woff,
                _ => return None,
            };
            if read_u16(data, offset + 30)? != 0 {
                return None;
            }

            let family_end = family_offset.checked_add(family_length)?;
            if family_offset < strings_offset || family_end > data.len() {
                return None;
            }
            let family = data.get(family_offset..family_end)?;
            let face = FontCatalogFace {
                face_id,
                ttc_index,
                style: FfiFaceStyle { weight, width, slope },
                format,
            };
            if !is_valid_face(family, &face) || face_by_id.contains_key(&face_id) {
                return None;
            }

            faces.push(ParsedFace {
                family_offset,
                family_length,
                face,
            });
            face_by_id.insert(face_id, index);
            faces_by_family.entry(family_hash(family)).or_default().push(index);
        }

        Some(Self {
            data: catalog_data,
            generation,
            faces,
            face_by_id,
            faces_by_family,
        })
    }

    pub(crate) fn empty(generation: u64) -> Self {
        Self {
            data: Box::new([]),
            generation,
            faces: Vec::new(),
            face_by_id: HashMap::new(),
            faces_by_family: HashMap::new(),
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn face_by_id(&self, face_id: FaceId) -> Option<FontCatalogFace> {
        Some(self.faces[*self.face_by_id.get(&face_id)?].face)
    }

    /// The faces of a family, in the order in which they were added.
    pub(crate) fn faces_of_family(&self, family: &[u8]) -> impl Iterator<Item = FontCatalogFace> {
        let data = self.data.as_ref().as_ref();
        self.faces_by_family
            .get(&family_hash(family))
            .into_iter()
            .flatten()
            .map(|index| self.faces[*index])
            .filter(move |face| {
                // NB: parse() checked the range.
                data[face.family_offset..][..face.family_length].eq_ignore_ascii_case(family)
            })
            .map(|face| face.face)
    }

    pub(crate) fn match_style(&self, family: &[u8], style: FfiFaceStyle) -> Option<FontCatalogFace> {
        self.faces_of_family(family).find(|face| face.style == style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(face_id: u64, weight: u16, width: u16, slope: u8) -> FontCatalogFace {
        FontCatalogFace {
            face_id: FaceId(face_id),
            ttc_index: 2,
            style: FfiFaceStyle { weight, width, slope },
            format: FontFileFormat::OpenType,
        }
    }

    fn parse(bytes: &[u8], generation: u64) -> Option<FontCatalog> {
        FontCatalog::parse(Box::new(bytes.to_vec()), generation)
    }

    fn serialized_catalog() -> Vec<u8> {
        let mut builder = FontCatalogBuilder::new(42);
        assert!(builder.add_face(b"Example Sans", face(17, 400, 5, 0)));
        assert!(builder.add_face(b"Example Sans", face(23, 700, 5, 1)));
        builder.serialize().unwrap()
    }

    #[test]
    fn round_trip_and_lookup() {
        let catalog = parse(&serialized_catalog(), 42).unwrap();
        assert_eq!(catalog.generation(), 42);
        let faces: Vec<_> = catalog.faces_of_family(b"example sans").collect();
        assert_eq!(faces, [face(17, 400, 5, 0), face(23, 700, 5, 1)]);

        let style = |weight, slope| FfiFaceStyle {
            weight,
            width: 5,
            slope,
        };
        assert_eq!(
            catalog.match_style(b"EXAMPLE SANS", style(700, 1)),
            Some(face(23, 700, 5, 1))
        );
        assert_eq!(catalog.match_style(b"Example Sans", style(500, 0)), None);

        assert_eq!(catalog.face_by_id(FaceId(17)), Some(face(17, 400, 5, 0)));
        assert_eq!(catalog.face_by_id(FaceId(99)), None);
    }

    #[test]
    fn builder_rejects_invalid_faces() {
        let mut builder = FontCatalogBuilder::new(1);
        assert!(!builder.add_face(b"Invalid ID", face(0, 400, 5, 0)));
        assert!(!builder.add_face(b"Invalid", face(1, 400, 5, 3)));
        assert!(builder.add_face(b"Valid", face(1, 400, 5, 0)));
        assert!(!builder.add_face(b"Duplicate", face(1, 400, 5, 0)));
        assert!(!builder.add_face(b"", face(2, 400, 5, 0)));
        assert!(!builder.add_face(b"\xff", face(2, 400, 5, 0)));
        assert!(!builder.add_face(b"Bad Weight", face(3, 0, 5, 0)));
        assert!(!builder.add_face(b"Bad Weight", face(3, 1001, 5, 0)));
        assert!(!builder.add_face(b"Bad Width", face(3, 400, 0, 0)));
        assert!(!builder.add_face(b"Bad Width", face(3, 400, 10, 0)));
    }

    #[test]
    fn parser_rejects_malformed_snapshots() {
        let original = serialized_catalog();
        assert!(parse(&original[..original.len() - 1], 42).is_none());
        assert!(parse(&original, 41).is_none());
        assert!(parse(&[&original[..], &[0]].concat(), 42).is_none());

        // The magic, the version, the ID, the slope, the format and the padding of a face, and a string.
        for (offset, value) in [(0, b'X'), (8, 2), (48, 0), (76, 3), (77, 2), (78, 1), (112, 0xff)] {
            let mut bytes = original.clone();
            bytes[offset] = value;
            assert!(parse(&bytes, 42).is_none(), "byte {offset}");
        }

        let mut invalid_weight = original.clone();
        invalid_weight[72..74].fill(0);
        assert!(parse(&invalid_weight, 42).is_none());

        let mut out_of_range_string = original.clone();
        out_of_range_string[56..64].fill(0xff);
        assert!(parse(&out_of_range_string, 42).is_none());

        let mut duplicate_id = original.clone();
        duplicate_id.copy_within(48..56, 80);
        assert!(parse(&duplicate_id, 42).is_none());
    }
}
