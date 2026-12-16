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

fn main() -> Result<(), Box<dyn Error>> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);

    let mut config = cbindgen::Config {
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
        namespaces: Some(vec!["Media".to_string()]),
        ..cbindgen::Config::default()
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

    let sources: Vec<PathBuf> = SOURCES.iter().map(|source| manifest_dir.join(source)).collect();
    for source in &sources {
        println!("cargo:rerun-if-changed={}", source.display());
    }
    ladybird_build_support::generate_ffi_header_strict(
        config,
        &sources,
        &out_dir,
        Path::new("LibMediaCodecs/VocabularyRustFFI.h"),
    );
    Ok(())
}
