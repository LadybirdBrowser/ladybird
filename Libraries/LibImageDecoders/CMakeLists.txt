set(LIBGFX_IMAGE_FORMATS_DIR "${LADYBIRD_SOURCE_DIR}/Libraries/LibGfx/ImageFormats")

set(SOURCES
    ${LIBGFX_IMAGE_FORMATS_DIR}/AVIFLoader.cpp
    ${LIBGFX_IMAGE_FORMATS_DIR}/BMPLoader.cpp
    ${LIBGFX_IMAGE_FORMATS_DIR}/GIFLoader.cpp
    ${LIBGFX_IMAGE_FORMATS_DIR}/ICOLoader.cpp
    ${LIBGFX_IMAGE_FORMATS_DIR}/ImageDecoder.cpp
    ${LIBGFX_IMAGE_FORMATS_DIR}/JPEGGainMap.cpp
    ${LIBGFX_IMAGE_FORMATS_DIR}/JPEGLoader.cpp
    ${LIBGFX_IMAGE_FORMATS_DIR}/JPEGXLLoader.cpp
    ${LIBGFX_IMAGE_FORMATS_DIR}/PNGLoader.cpp
    ${LIBGFX_IMAGE_FORMATS_DIR}/WebPLoader.cpp
)

ladybird_lib(LibImageDecoders imagedecoders)

import_rust_crate(
    MANIFEST_PATH Rust/Cargo.toml
    CRATE_NAME libimagedecoders_rust
    FEATURES allocator
    FFI_HEADER RustFFI.h
    PANIC_UNWIND
)

target_link_libraries(LibImageDecoders PRIVATE
    LibCore
    LibCrypto
    LibFileSystem
    LibGfx
    LibIPC
    LibTextCodec
    LibUnicode
    LibXML
    JPEG::JPEG
    WebP::webp
    WebP::webpdecoder
    WebP::webpdemux
    WebP::libwebpmux
    avif
    libimagedecoders_rust
)

target_include_directories(LibImageDecoders PRIVATE ${WUFFS_INCLUDE_DIR})

test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libimagedecoders_rust)
