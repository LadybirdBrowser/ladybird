# The renderer's client of its ScreenCaptureServer is the crate, which LibWeb's archive holds. C++ has the types of the
# protocols from LibWebCommon (see its CMakeLists.txt).
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libscreencapture_rust IN libweb_bindings_rust)
add_rust_test_dependencies(libscreencapture_rust LibCore LibIPC)
