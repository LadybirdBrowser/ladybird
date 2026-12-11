add_library(LibMedia INTERFACE)
target_link_libraries(LibMedia INTERFACE LibMediaCodecs)
set_target_properties(LibMedia PROPERTIES EXPORT_NAME Media)
ladybird_install_library_headers(LibMedia Media)
add_lagom_library_install_rules(LibMedia ALIAS_NAME Media)

test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libmedia_rust
    ENVIRONMENT "LADYBIRD_BUILD_DIRECTORY=${CMAKE_BINARY_DIR}" "LADYBIRD_LIBRARY_DIRECTORY=$<TARGET_LINKER_FILE_DIR:LibMediaCodecs>")
add_dependencies(libmedia_rust-test LibCore LibIPC LibMediaCodecs)
