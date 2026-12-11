/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::codecs::h265;

// The values of LadybirdMediaVAAPIProfile in Libraries/LibMediaCodecs/FFmpeg/FFmpegHardwareDecoderShim.h, which
// declares the same functions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum VAAPIProfile {
    VP9Profile0 = 0,
    VP9Profile2 = 1,
    AV1Profile0 = 2,
    H264ConstrainedBaseline = 3,
    H264Main = 4,
    H264High = 5,
    HEVCMain = 6,
    HEVCMain10 = 7,
}

unsafe extern "C" {
    fn ladybird_media_vaapi_display_exists() -> bool;
    fn ladybird_media_vaapi_display_decodes_profile(profile: VAAPIProfile, bit_depth: u8) -> bool;
    #[cfg(test)]
    fn ladybird_media_vaapi_display_create_for_testing() -> bool;
}

struct ProfileAndBitDepth {
    profile: VAAPIProfile,
    bit_depth: u8,
}

impl ProfileAndBitDepth {
    fn new(profile: VAAPIProfile) -> Self {
        Self { profile, bit_depth: 8 }
    }
}

// The profile FFmpeg asks the driver to decode the stream with, which follows from the profile its headers name.
fn profile_for(codec: &ParsedCodec) -> Option<ProfileAndBitDepth> {
    match codec.codec_id() {
        CodecID::VP9 => {
            let Some(parameters) = codec.vp9_parameters() else {
                return Some(ProfileAndBitDepth::new(VAAPIProfile::VP9Profile0));
            };
            let bit_depth = parameters.bit_depth.max(8);
            if parameters.profile == 0 {
                return Some(ProfileAndBitDepth {
                    profile: VAAPIProfile::VP9Profile0,
                    bit_depth,
                });
            }
            if parameters.profile == 2 {
                return Some(ProfileAndBitDepth {
                    profile: VAAPIProfile::VP9Profile2,
                    bit_depth,
                });
            }
            None
        }
        CodecID::AV1 => {
            let Some(parameters) = codec.av1_parameters() else {
                return Some(ProfileAndBitDepth::new(VAAPIProfile::AV1Profile0));
            };
            if parameters.profile != 0 {
                return None;
            }
            Some(ProfileAndBitDepth {
                profile: VAAPIProfile::AV1Profile0,
                bit_depth: parameters.bit_depth.max(8),
            })
        }
        CodecID::H264 => {
            let Some(parameters) = codec.h264_parameters() else {
                return Some(ProfileAndBitDepth::new(VAAPIProfile::H264High));
            };
            // ITU-T H.264 (08/2024), A.2.1.1: "Conformance of a bitstream to the Constrained Baseline profile is indicated by
            // profile_idc being equal to 66 with constraint_set1_flag being equal to 1."
            const CONSTRAINT_SET1_FLAG: u8 = 0x40;
            match parameters.profile_idc {
                66 => {
                    if (parameters.constraint_set_flags & CONSTRAINT_SET1_FLAG) == 0 {
                        return None;
                    }
                    Some(ProfileAndBitDepth::new(VAAPIProfile::H264ConstrainedBaseline))
                }
                77 => Some(ProfileAndBitDepth::new(VAAPIProfile::H264Main)),
                100 => Some(ProfileAndBitDepth::new(VAAPIProfile::H264High)),
                _ => None,
            }
        }
        CodecID::H265 => {
            let Some(parameters) = codec.h265_parameters() else {
                return Some(ProfileAndBitDepth::new(VAAPIProfile::HEVCMain));
            };
            let mut profile_idc = parameters.profile_idc;
            // FFmpeg takes the profile from the compatibility flags of a stream that names none.
            if profile_idc == 0 {
                let compatible_profile = parameters.profile();
                if compatible_profile == Some(h265::Profile::Main) {
                    profile_idc = 1;
                } else if compatible_profile == Some(h265::Profile::Main10) {
                    profile_idc = 2;
                }
            }
            if profile_idc == 1 {
                return Some(ProfileAndBitDepth::new(VAAPIProfile::HEVCMain));
            }
            if profile_idc == 2 {
                return Some(ProfileAndBitDepth {
                    profile: VAAPIProfile::HEVCMain10,
                    bit_depth: 10,
                });
            }
            None
        }
        _ => None,
    }
}

// A VA-API display on one GPU's render node, with its driver loaded. A process creates its own before it is sandboxed,
// since loading the driver reads files that the sandbox does not allow.
pub struct VAAPIDisplay(());

impl VAAPIDisplay {
    // None unless the process has created its display.
    pub fn the() -> Option<VAAPIDisplay> {
        // SAFETY: The function only reads whether the process has created its display.
        if !unsafe { ladybird_media_vaapi_display_exists() } {
            return None;
        }
        Some(VAAPIDisplay(()))
    }

    // Whether the driver decodes the stream into 4:2:0 surfaces of 8 or 10 bits, going by the profile and bit depth
    // its parameters name.
    pub fn decodes(&self, codec: &ParsedCodec) -> bool {
        let Some(profile) = profile_for(codec) else {
            return false;
        };
        // SAFETY: The function only reads the profiles of the process's display.
        unsafe { ladybird_media_vaapi_display_decodes_profile(profile.profile, profile.bit_depth) }
    }
}

// Creates the process's display on the render node of the first of the machine's Vulkan devices that it can be created
// on, unless there is one. Returns whether the process has a display.
#[cfg(test)]
pub fn create_vaapi_display_for_testing() -> bool {
    // SAFETY: The function takes nothing, and serializes the creation of the process's display.
    unsafe { ladybird_media_vaapi_display_create_for_testing() }
}
