set(SOURCES
    ${LADYBIRD_SOURCE_DIR}/Libraries/LibGfx/ImageFormats/ImageDecoder.cpp
)

ladybird_lib(LibImageDecoders imagedecoders)

import_rust_crate(
    MANIFEST_PATH Rust/Cargo.toml
    CRATE_NAME libimagedecoders_rust
    FEATURES allocator
    FFI_HEADER RustFFI.h
    PANIC_UNWIND
)

# What the decoders call in C++. This is apart from LibImageDecoders, as the crate of the ImageDecoder includes the decoders
# themselves.
set(SOURCES
    AVIFShim.cpp
    GIFShim.cpp
    WebPShim.cpp
)
ladybird_lib(LibImageDecoderShims imagedecodershims TYPE STATIC)
# NB: The header of the crate includes headers of LibGfx, which the shims do not link.
add_dependencies(LibImageDecoderShims libimagedecoders_rust-ffi-headers generate_PointCodecs.h generate_SizeCodecs.h)
target_include_directories(LibImageDecoderShims PRIVATE ${WUFFS_INCLUDE_DIR})
target_link_libraries(LibImageDecoderShims PRIVATE LibCore WebP::webpdecoder WebP::webpdemux avif)

target_link_libraries(LibImageDecoders PRIVATE LibCore LibGfx LibIPC libimagedecoders_rust LibImageDecoderShims)

test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libimagedecoders_rust)
