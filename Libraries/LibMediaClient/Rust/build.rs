/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::error::Error;
use std::path::{Path, PathBuf};

// Each endpoint's definition, by its directory under the source root and its name.
const ENDPOINTS: [(&str, &str); 6] = [
    ("Services/MediaServer", "EncodedAudioReader"),
    ("Services/MediaServer", "EncodedAudioWriter"),
    ("Services/MediaServer", "LiveAudioFeedReader"),
    ("Services/MediaServer", "LiveAudioFeedWriter"),
    ("Services/MediaServer", "MediaClient"),
    ("Services/MediaServer", "MediaServer"),
];

// The files that declare the C ABI and its types: the client's, the shared vocabulary that crosses as it is, and the
// decoder that C++ holds by a handle.
const FFI_SOURCES: [&str; 20] = [
    "src/ffi.rs",
    "src/client.rs",
    "src/connection.rs",
    "src/live_audio_feed.rs",
    "src/remote_audio_encoder.rs",
    "src/remote_live_audio_source.rs",
    "src/remote_live_picture_source.rs",
    "src/remote_live_source.rs",
    "src/remote_media_stream.rs",
    "src/remote_playback_manager.rs",
    "src/remote_video_encoder.rs",
    "../../LibMedia/Rust/src/codecs/stream_format_tracker.rs",
    "../../LibMedia/Rust/src/decoder_error.rs",
    "../../LibMedia/Rust/src/media_support.rs",
    "../../LibMedia/Rust/src/playback_debug_info.rs",
    "../../LibMedia/Rust/src/playback_mode.rs",
    "../../LibMedia/Rust/src/playback_states/playback_state.rs",
    "../../LibMedia/Rust/src/track.rs",
    "../../LibMedia/Rust/src/track_type.rs",
    "../../LibMediaCodecs/Rust/src/ffmpeg/ffmpeg_audio_decoder.rs",
];

pub fn generate_ffi_header(manifest_dir: &Path, out_dir: &Path) {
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
        includes: vec![
            "AK/SharedMemoryValue.h".to_string(),
            "AK/Span.h".to_string(),
            "LibIPC/TransportHandleFFI.h".to_string(),
        ],
        after_includes: Some(
            "namespace Audio {\nclass SampleSpecification;\n}\n\nnamespace Media {\nclass AudioBlock;\n}".to_string(),
        ),
        usize_is_size_t: true,
        namespaces: Some(vec!["MediaClient".to_string(), "RustFFI".to_string()]),
        ..cbindgen::Config::default()
    };
    for (rust_name, cpp_name) in [
        ("Span", "AK::ReadonlySpan"),
        ("FfiTransportHandle", "LadybirdIPCTransportHandle"),
        ("SampleSpecification", "Audio::SampleSpecification"),
        ("AudioBlock", "Media::AudioBlock"),
        (
            "DurationRepresentation",
            "AK::SharedMemoryCodec<AK::Duration>::Representation",
        ),
    ] {
        config.export.rename.insert(rust_name.to_string(), cpp_name.to_string());
    }
    let sources: Vec<PathBuf> = FFI_SOURCES.iter().map(|source| manifest_dir.join(source)).collect();
    for source in &sources {
        println!("cargo:rerun-if-changed={}", source.display());
    }
    ladybird_build_support::generate_ffi_header(config, &sources, out_dir, Path::new("MediaClient/RustFFI.h"));
}

fn main() -> Result<(), Box<dyn Error>> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    let source_root = manifest_dir.join("../../..");

    generate_ffi_header(&manifest_dir, &out_dir);

    ladybird_build_support::generate_ipc_rust_modules(ENDPOINTS.map(|(directory, endpoint)| {
        (
            source_root.join(directory).join(format!("{endpoint}.ipc")),
            out_dir.join(format!("{endpoint}Endpoint.rs")),
        )
    }))
}
