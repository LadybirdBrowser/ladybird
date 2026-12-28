set(SOURCES
    Parser/Parser.cpp
    DOM/Node.cpp
)

ladybird_lib(LibXML xml EXPLICIT_SYMBOL_EXPORT)

import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libxml_rust FEATURES allocator FFI_HEADER RustFFI.h)
target_link_libraries(LibXML PRIVATE libxml_rust)

test_rust_crate(
    MANIFEST_PATH Rust/Cargo.toml
    CRATE_NAME libxml_rust
    TESTS
        tape
        xmlconf
    EXAMPLES
        xmlalloc
        xmlcheck
        xmldump
        xmlfuzz
)
