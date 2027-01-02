set(SOURCES
    Connection.cpp
    DevToolsHost.cpp
    DevToolsServer.cpp
    FirefoxClient.cpp
)

if (APPLE)
    list(APPEND SOURCES LaunchApplicationMacOS.mm)
    set_source_files_properties(LaunchApplicationMacOS.mm PROPERTIES COMPILE_FLAGS "-fobjc-arc")
endif()

ladybird_lib(LibDevTools devtools EXPLICIT_SYMBOL_EXPORT)
target_link_libraries(LibDevTools PRIVATE libdevtools_rust LibCore LibFileSystem LibHTTP LibIPC LibRequests LibTextCodec LibUnicode LibURL LibWebCommon)

import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libdevtools_rust FEATURES allocator FFI_HEADER RustFFI.h)
if ((LINUX OR BSD) AND BUILD_SHARED_LIBS)
    target_link_options(LibDevTools PRIVATE LINKER:--exclude-libs=liblibdevtools_rust.a)
endif()
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libdevtools_rust LINKS_AK)

if (APPLE)
    target_link_libraries(LibDevTools PRIVATE "-framework AppKit")
endif()
