set(SOURCES
    DemuxerScanState.cpp
    PlaybackDebugInfo.cpp
    TimeRanges.cpp
    Track.cpp
)

ladybird_lib(LibMedia media EXPLICIT_SYMBOL_EXPORT)
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libmedia_rust)
target_link_libraries(LibMedia PRIVATE LibAudio LibIPC)
target_link_libraries(LibMedia PUBLIC LibMediaCodecs)
