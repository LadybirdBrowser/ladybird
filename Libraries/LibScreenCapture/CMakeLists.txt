# The renderer's client of its ScreenCaptureServer is the crate, which LibWeb's archive holds. C++ has the types of the
# protocols from LibWebCommon (see its CMakeLists.txt).
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libscreencapture_rust
    ENVIRONMENT "LADYBIRD_BUILD_DIRECTORY=${CMAKE_BINARY_DIR}" "LADYBIRD_LIBRARY_DIRECTORY=$<TARGET_LINKER_FILE_DIR:LibCore>")
add_dependencies(libscreencapture_rust-test LibCore LibIPC)
