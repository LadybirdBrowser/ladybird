/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use bytes::Bytes;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PayloadDescriptorError {
    /// The packet ends within its payload descriptor, or right after it.
    Truncated,
    /// A VP9 picture lists more references than the three that RFC 9628 allows.
    TooManyReferences,
}

struct DescriptorReader<'a> {
    packet: &'a Bytes,
    offset: usize,
}

impl<'a> DescriptorReader<'a> {
    fn new(packet: &'a Bytes) -> Self {
        Self { packet, offset: 0 }
    }

    fn read_u8(&mut self) -> Result<u8, PayloadDescriptorError> {
        let byte = *self.packet.get(self.offset).ok_or(PayloadDescriptorError::Truncated)?;
        self.offset += 1;
        Ok(byte)
    }

    fn skip(&mut self, count: usize) -> Result<(), PayloadDescriptorError> {
        if self.packet.len() - self.offset < count {
            return Err(PayloadDescriptorError::Truncated);
        }
        self.offset += count;
        Ok(())
    }

    fn into_payload(self) -> Result<Bytes, PayloadDescriptorError> {
        if self.offset >= self.packet.len() {
            return Err(PayloadDescriptorError::Truncated);
        }
        Ok(self.packet.slice(self.offset..))
    }
}

fn is_set(byte: u8, bit: u8) -> bool {
    byte & bit != 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Vp8PayloadDescriptor {
    pub begins_frame: bool,
}

// https://datatracker.ietf.org/doc/html/rfc7741#section-4.2
pub fn parse_vp8_payload_descriptor(packet: &Bytes) -> Result<(Vp8PayloadDescriptor, Bytes), PayloadDescriptorError> {
    let mut reader = DescriptorReader::new(packet);
    let required = reader.read_u8()?;
    let has_extension = is_set(required, 0x80);
    let starts_partition = is_set(required, 0x10);
    let partition_index = required & 0x07;
    if has_extension {
        let extension = reader.read_u8()?;
        let has_picture_id = is_set(extension, 0x80);
        let has_tl0_picture_index = is_set(extension, 0x40);
        let has_temporal_layer_index = is_set(extension, 0x20);
        let has_key_index = is_set(extension, 0x10);
        if has_picture_id && is_set(reader.read_u8()?, 0x80) {
            reader.skip(1)?;
        }
        if has_tl0_picture_index {
            reader.skip(1)?;
        }
        if has_temporal_layer_index || has_key_index {
            reader.skip(1)?;
        }
    }
    let descriptor = Vp8PayloadDescriptor {
        begins_frame: starts_partition && partition_index == 0,
    };
    Ok((descriptor, reader.into_payload()?))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Vp9PayloadDescriptor {
    pub is_inter_picture_predicted: bool,
    pub begins_layer_frame: bool,
    pub ends_layer_frame: bool,
    /// Only known when the descriptor has layer indices.
    pub spatial_layer: Option<u8>,
    pub is_inter_layer_predicted: bool,
}

const VP9_MAX_REFERENCES: usize = 3;

// https://datatracker.ietf.org/doc/html/rfc9628#section-4.2
pub fn parse_vp9_payload_descriptor(packet: &Bytes) -> Result<(Vp9PayloadDescriptor, Bytes), PayloadDescriptorError> {
    let mut reader = DescriptorReader::new(packet);
    let required = reader.read_u8()?;
    let has_picture_id = is_set(required, 0x80);
    let is_inter_picture_predicted = is_set(required, 0x40);
    let has_layer_indices = is_set(required, 0x20);
    // F "MUST also be set to zero and ignored by receivers" if I is.
    let is_flexible_mode = has_picture_id && is_set(required, 0x10);
    let begins_layer_frame = is_set(required, 0x08);
    let ends_layer_frame = is_set(required, 0x04);
    let has_scalability_structure = is_set(required, 0x02);

    if has_picture_id && is_set(reader.read_u8()?, 0x80) {
        reader.skip(1)?;
    }

    let mut spatial_layer = None;
    let mut is_inter_layer_predicted = false;
    if has_layer_indices {
        let layer_indices = reader.read_u8()?;
        spatial_layer = Some((layer_indices >> 1) & 0x07);
        is_inter_layer_predicted = is_set(layer_indices, 0x01);
        if !is_flexible_mode {
            // TL0PICIDX
            reader.skip(1)?;
        }
    }

    if is_flexible_mode && is_inter_picture_predicted {
        // N: whether another P_DIFF follows.
        for reference_count in 1..=VP9_MAX_REFERENCES {
            if !is_set(reader.read_u8()?, 0x01) {
                break;
            }
            if reference_count == VP9_MAX_REFERENCES {
                return Err(PayloadDescriptorError::TooManyReferences);
            }
        }
    }

    if has_scalability_structure {
        skip_vp9_scalability_structure(&mut reader)?;
    }

    let descriptor = Vp9PayloadDescriptor {
        is_inter_picture_predicted,
        begins_layer_frame,
        ends_layer_frame,
        spatial_layer,
        is_inter_layer_predicted,
    };
    Ok((descriptor, reader.into_payload()?))
}

// https://datatracker.ietf.org/doc/html/rfc9628#section-4.2.1
fn skip_vp9_scalability_structure(reader: &mut DescriptorReader) -> Result<(), PayloadDescriptorError> {
    let header = reader.read_u8()?;
    let spatial_layer_count = usize::from(header >> 5) + 1;
    let has_resolutions = is_set(header, 0x10);
    let has_picture_group = is_set(header, 0x08);
    if has_resolutions {
        // A 16-bit width and height per spatial layer.
        reader.skip(spatial_layer_count * 4)?;
    }
    if has_picture_group {
        let picture_count = reader.read_u8()?;
        for _ in 0..picture_count {
            let picture = reader.read_u8()?;
            let reference_count = usize::from((picture >> 2) & 0x03);
            reader.skip(reference_count)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vp8(bytes: &[u8]) -> Result<(Vp8PayloadDescriptor, Bytes), PayloadDescriptorError> {
        parse_vp8_payload_descriptor(&Bytes::copy_from_slice(bytes))
    }

    fn vp9(bytes: &[u8]) -> Result<(Vp9PayloadDescriptor, Bytes), PayloadDescriptorError> {
        parse_vp9_payload_descriptor(&Bytes::copy_from_slice(bytes))
    }

    fn vp8_payload(bytes: &[u8]) -> Vec<u8> {
        vp8(bytes).unwrap().1.to_vec()
    }

    fn vp9_payload(bytes: &[u8]) -> Vec<u8> {
        vp9(bytes).unwrap().1.to_vec()
    }

    fn assert_every_cut_is_truncated<T: std::fmt::Debug>(
        packet: &[u8],
        descriptor_size: usize,
        parse: impl Fn(&[u8]) -> Result<T, PayloadDescriptorError>,
    ) {
        assert!(parse(packet).is_ok());
        for size in 0..=descriptor_size {
            assert_eq!(
                parse(&packet[..size]).unwrap_err(),
                PayloadDescriptorError::Truncated,
                "cut to {size} bytes"
            );
        }
    }

    #[test]
    fn vp8_minimal_descriptors_are_one_byte() {
        let (descriptor, payload) = vp8(&[0x10, 0xaa, 0xbb]).unwrap();
        assert!(descriptor.begins_frame);
        assert_eq!(payload.as_ref(), [0xaa, 0xbb]);
        assert!(!vp8(&[0x00, 0xaa]).unwrap().0.begins_frame);
    }

    #[test]
    fn vp8_frames_begin_at_the_start_of_the_first_partition() {
        assert!(vp8(&[0x10, 0xaa]).unwrap().0.begins_frame);
        assert!(!vp8(&[0x11, 0xaa]).unwrap().0.begins_frame);
        assert!(!vp8(&[0x01, 0xaa]).unwrap().0.begins_frame);
    }

    #[test]
    fn vp8_descriptors_without_an_extension_ignore_the_bytes_after_them() {
        assert_eq!(vp8_payload(&[0x10, 0xf0, 0x80, 0x00]), [0xf0, 0x80, 0x00]);
    }

    #[test]
    fn vp8_descriptors_with_every_optional_field_are_skipped() {
        let packet = [0x90, 0xf0, 0x92, 0x34, 0x56, 0xe5, 0xaa];
        let (descriptor, payload) = vp8(&packet).unwrap();
        assert!(descriptor.begins_frame);
        assert_eq!(payload.as_ref(), [0xaa]);
        assert_every_cut_is_truncated(&packet, 6, vp8);
    }

    #[test]
    fn vp8_picture_ids_are_7_or_15_bits() {
        assert_eq!(vp8_payload(&[0x90, 0x80, 0x12, 0xaa]), [0xaa]);
        assert_eq!(vp8_payload(&[0x90, 0x80, 0x92, 0x34, 0xaa]), [0xaa]);
    }

    #[test]
    fn vp8_temporal_layer_and_key_indices_share_a_byte() {
        assert_eq!(vp8_payload(&[0x90, 0x20, 0xc0, 0xaa]), [0xaa]);
        assert_eq!(vp8_payload(&[0x90, 0x10, 0x05, 0xaa]), [0xaa]);
        assert_eq!(vp8_payload(&[0x90, 0x30, 0xc5, 0xaa]), [0xaa]);
        assert_eq!(vp8_payload(&[0x90, 0x40, 0x07, 0xaa]), [0xaa]);
    }

    #[test]
    fn vp9_minimal_descriptors_are_one_byte() {
        let (descriptor, payload) = vp9(&[0x0c, 0xaa, 0xbb]).unwrap();
        assert_eq!(
            descriptor,
            Vp9PayloadDescriptor {
                is_inter_picture_predicted: false,
                begins_layer_frame: true,
                ends_layer_frame: true,
                spatial_layer: None,
                is_inter_layer_predicted: false,
            }
        );
        assert_eq!(payload.as_ref(), [0xaa, 0xbb]);
        assert_every_cut_is_truncated(&[0x0c, 0xaa], 1, vp9);
    }

    #[test]
    fn vp9_descriptors_with_every_optional_field_are_read() {
        let packet = [
            0xff, // I, P, L, F, B, E, V, Z
            0x92, 0x34, // 15-bit picture ID
            0x55, // TID 2, U, SID 2, D
            0x03, 0x05, 0x06, // Three P_DIFFs
            0x38, // N_S 1, Y, G
            0x05, 0x00, 0x02, 0xd0, 0x0a, 0x00, 0x05, 0xa0, // Two widths and heights
            0x02, // N_G
            0x04, 0x01, // TID 0 with one P_DIFF
            0x38, 0x01, 0x02, // TID 1, U with two P_DIFFs
            0xaa, 0xbb,
        ];
        let (descriptor, payload) = vp9(&packet).unwrap();
        assert_eq!(
            descriptor,
            Vp9PayloadDescriptor {
                is_inter_picture_predicted: true,
                begins_layer_frame: true,
                ends_layer_frame: true,
                spatial_layer: Some(2),
                is_inter_layer_predicted: true,
            }
        );
        assert_eq!(payload.as_ref(), [0xaa, 0xbb]);
        assert_every_cut_is_truncated(&packet, packet.len() - 2, vp9);
    }

    #[test]
    fn vp9_picture_ids_are_7_or_15_bits() {
        assert_eq!(vp9_payload(&[0x8c, 0x12, 0xaa]), [0xaa]);
        assert_eq!(vp9_payload(&[0x8c, 0x92, 0x34, 0xaa]), [0xaa]);
        assert_every_cut_is_truncated(&[0x8c, 0x92, 0x34, 0xaa], 3, vp9);
    }

    #[test]
    fn vp9_non_flexible_mode_has_a_tl0_picture_index_and_no_references() {
        let packet = [0xe8, 0x12, 0x22, 0x07, 0x01, 0xaa];
        let (descriptor, payload) = vp9(&packet).unwrap();
        assert!(descriptor.is_inter_picture_predicted);
        assert_eq!(descriptor.spatial_layer, Some(1));
        assert!(!descriptor.is_inter_layer_predicted);
        assert_eq!(payload.as_ref(), [0x01, 0xaa]);
        assert_every_cut_is_truncated(&packet, 4, vp9);

        // Without layer indices there is no TL0PICIDX either.
        assert_eq!(vp9_payload(&[0x48, 0x07, 0xaa]), [0x07, 0xaa]);
        // With a 15-bit picture ID.
        assert_eq!(vp9_payload(&[0xa8, 0x81, 0x02, 0x00, 0x07, 0xff]), [0xff]);
    }

    #[test]
    fn vp9_flexible_mode_takes_up_to_three_references() {
        assert_eq!(vp9_payload(&[0xd8, 0x01, 0x02, 0xaa]), [0xaa]);
        assert_eq!(vp9_payload(&[0xd8, 0x01, 0x03, 0x04, 0xaa]), [0xaa]);
        assert_eq!(vp9_payload(&[0xd8, 0x01, 0x03, 0x05, 0x06, 0xaa]), [0xaa]);
        assert_eq!(
            vp9(&[0xd0, 0x01, 0x03, 0x05, 0x07, 0x08, 0xaa]).unwrap_err(),
            PayloadDescriptorError::TooManyReferences
        );
        assert_every_cut_is_truncated(&[0xd8, 0x01, 0x03, 0x05, 0x06, 0xaa], 5, vp9);
    }

    #[test]
    fn vp9_flexible_mode_is_ignored_without_a_picture_id() {
        // Layer indices and a TL0PICIDX, and no references.
        let (descriptor, payload) = vp9(&[0x78, 0x02, 0x07, 0xff]).unwrap();
        assert!(descriptor.is_inter_picture_predicted);
        assert_eq!(descriptor.spatial_layer, Some(1));
        assert_eq!(payload.as_ref(), [0xff]);
    }

    #[test]
    fn vp9_scalability_structures_are_skipped_with_or_without_resolutions_and_picture_groups() {
        assert_eq!(vp9_payload(&[0x0e, 0x40, 0xaa]), [0xaa]);
        // Reserved bits do not say that a picture group follows.
        assert_eq!(vp9_payload(&[0x0e, 0x46, 0xaa]), [0xaa]);

        let with_resolutions = [0x0e, 0x30, 0x01, 0x40, 0x00, 0xb4, 0x02, 0x80, 0x01, 0x68, 0xaa];
        assert_eq!(vp9_payload(&with_resolutions), [0xaa]);
        assert_every_cut_is_truncated(&with_resolutions, 10, vp9);

        let with_picture_group = [0x0e, 0x08, 0x02, 0x00, 0x2c, 0x01, 0x02, 0x03, 0xaa];
        assert_eq!(vp9_payload(&with_picture_group), [0xaa]);
        assert_every_cut_is_truncated(&with_picture_group, 8, vp9);

        // Two spatial layers with their resolutions, and a picture group of two whose second picture has a reference.
        let with_both = [0x0a, 0x38, 1, 0x40, 0, 0xb4, 2, 0x80, 1, 0x68, 2, 0x00, 0x24, 1, 0xaa];
        assert_eq!(vp9_payload(&with_both), [0xaa]);
        assert_every_cut_is_truncated(&with_both, with_both.len() - 1, vp9);

        // A picture group without pictures.
        assert_eq!(vp9_payload(&[0x0e, 0x08, 0x00, 0xaa]), [0xaa]);
    }
}
