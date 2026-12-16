/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::error::Error;
use std::path::{Path, PathBuf};

// The files that define the vocabulary that C++ shares: libmedia_rust's, and the limits of audio that LibAudio's crate
// defines.
const SOURCES: [&str; 7] = [
    "../src/codec_id.rs",
    "../src/decoder_capabilities.rs",
    "../src/decoder_error.rs",
    "../src/frame_flags.rs",
    "../src/limits.rs",
    "../src/track_type.rs",
    "../../../LibAudio/Rust/src/limits.rs",
];

// The files that define the enums that LibMediaCodecs' FFmpeg shims exchange with libmediadecoders_rust.
const FFMPEG_SHIM_SOURCES: [&str; 3] = [
    "../../../LibMediaCodecs/Rust/src/ffmpeg/ffmpeg_decoder_shim.rs",
    "../../../LibMediaCodecs/Rust/src/ffmpeg/ffmpeg_hardware_decoder_shim.rs",
    "../../../LibMediaCodecs/Rust/src/vaapi/vaapi_display.rs",
];

fn base_config() -> cbindgen::Config {
    cbindgen::Config {
        language: cbindgen::Language::Cxx,
        header: Some(
            "/*\n * Copyright (c) 2026-present, the Ladybird developers.\n *\n * SPDX-License-Identifier: BSD-2-Clause\n */"
                .to_string(),
        ),
        pragma_once: true,
        include_version: true,
        line_length: 120,
        tab_width: 4,
        no_includes: true,
        sys_includes: vec!["stdint.h".to_string(), "stddef.h".to_string()],
        usize_is_size_t: true,
        ..cbindgen::Config::default()
    }
}

fn source_paths(manifest_dir: &Path, sources: &[&str]) -> Vec<PathBuf> {
    let sources: Vec<PathBuf> = sources.iter().map(|source| manifest_dir.join(source)).collect();
    for source in &sources {
        println!("cargo:rerun-if-changed={}", source.display());
    }
    sources
}

// The shim headers declare their types at global scope, with names that start with LadybirdMedia.
fn generate_ffmpeg_shim_header(manifest_dir: &Path, out_dir: &Path) {
    let mut config = base_config();
    config.export.item_types = vec![cbindgen::ItemType::Enums];
    config.export.include = [
        "FFmpegHardwareAcceleration",
        "FFmpegHardwareLibrary",
        "FFmpegHardwareSurfaceKind",
        "FFmpegPixelFormat",
        "FFmpegSampleFormat",
        "FFmpegStatus",
        "VAAPIProfile",
    ]
    .map(String::from)
    .to_vec();
    config.export.prefix = Some("LadybirdMedia".to_string());

    ladybird_build_support::generate_ffi_header_strict(
        config,
        &source_paths(manifest_dir, &FFMPEG_SHIM_SOURCES),
        out_dir,
        Path::new("LibMediaCodecs/FFmpeg/FFmpegShimRustFFI.h"),
    );
}

fn main() -> Result<(), Box<dyn Error>> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);

    let mut config = cbindgen::Config {
        namespaces: Some(vec!["Media".to_string()]),
        ..base_config()
    };
    config.export.include = [
        "CodecID",
        "DecoderCapabilities",
        "DecoderErrorCategory",
        "FrameFlags",
        "TrackType",
    ]
    .map(String::from)
    .to_vec();
    config.export.exclude = ["MAX_DEMUXED_VIDEO_FRAME_COUNT", "MAXIMUM_MEDIA_DATA_BYTES"]
        .map(String::from)
        .to_vec();
    // C++ keeps FrameFlags an enum, for AK's operators and has_flag(), whose values are these constants.
    config
        .export
        .rename
        .insert("FrameFlags".to_string(), "FrameFlagBits".to_string());
    config.structure.derive_eq = true;

    ladybird_build_support::generate_ffi_header_strict(
        config,
        &source_paths(&manifest_dir, &SOURCES),
        &out_dir,
        Path::new("LibMediaCodecs/VocabularyRustFFI.h"),
    );

    generate_ffmpeg_shim_header(&manifest_dir, &out_dir);
    Ok(())
}
