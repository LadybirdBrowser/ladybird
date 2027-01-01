test_rust_crate(
    MANIFEST_PATH Rust/Cargo.toml
    CRATE_NAME libxml_rust
    IN libweb_bindings_rust
    TESTS
        tape
        xmlconf
    EXAMPLES
        xmlalloc
        xmlcheck
        xmldump
        xmlfuzz
)
