set(SOURCES
    MediaServerControllerClient.cpp
)

compile_ipc(../../Services/MediaServer/MediaServerControl.ipc ../../Services/MediaServer/MediaServerControlEndpoint.h)
compile_ipc(../../Services/MediaServer/MediaServerControlClient.ipc ../../Services/MediaServer/MediaServerControlClientEndpoint.h)

set(GENERATED_SOURCES
    ../../Services/MediaServer/MediaServerControlEndpoint.h
    ../../Services/MediaServer/MediaServerControlClientEndpoint.h
)

ladybird_lib(LibMediaClient mediaclient)
# The renderer's client is the crate, which LibWeb's archive holds.
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libmediaclient_rust
    ENVIRONMENT "LADYBIRD_BUILD_DIRECTORY=${CMAKE_BINARY_DIR}" "LADYBIRD_LIBRARY_DIRECTORY=$<TARGET_LINKER_FILE_DIR:LibMediaCodecs>")
add_dependencies(libmediaclient_rust-test LibCore LibIPC LibMediaCodecs)
target_link_libraries(LibMediaClient PRIVATE LibCore LibIPC)
