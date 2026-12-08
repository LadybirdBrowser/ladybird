set(SOURCES
    MediaServerControllerClient.cpp
)

compile_ipc(../../Services/MediaServer/MediaClient.ipc ../../Services/MediaServer/MediaClientEndpoint.h)
compile_ipc(../../Services/MediaServer/MediaServer.ipc ../../Services/MediaServer/MediaServerEndpoint.h)
compile_ipc(../../Services/MediaServer/MediaServerControl.ipc ../../Services/MediaServer/MediaServerControlEndpoint.h)
compile_ipc(../../Services/MediaServer/MediaServerControlClient.ipc ../../Services/MediaServer/MediaServerControlClientEndpoint.h)

set(GENERATED_SOURCES
    ../../Services/MediaServer/MediaClientEndpoint.h
    ../../Services/MediaServer/MediaServerEndpoint.h
    ../../Services/MediaServer/MediaServerControlEndpoint.h
    ../../Services/MediaServer/MediaServerControlClientEndpoint.h
)

ladybird_lib(LibMediaClient mediaclient)
# The renderer's client is the crate, which LibWeb's archive holds.
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libmediaclient_rust)
target_link_libraries(LibMediaClient PRIVATE LibCore LibGfx LibIPC LibMedia)
