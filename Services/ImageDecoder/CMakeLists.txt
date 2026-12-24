set(CMAKE_AUTOMOC OFF)
set(CMAKE_AUTORCC OFF)
set(CMAKE_AUTOUIC OFF)

# A decoder that panics over a damaged image fails that image, not the process.
import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME imagedecoder_service FEATURES allocator PANIC_UNWIND)
# The crate calls into the C++ event loop, thread pool and image codecs through their C interfaces.
target_link_libraries(imagedecoder_service INTERFACE LibImageDecoderShims LibCore LibThreading)

add_executable(ImageDecoder main.cpp)

if (LINUX)
    target_sources(ImageDecoder PRIVATE SandboxLinux.cpp)
elseif (APPLE)
    target_sources(ImageDecoder PRIVATE SandboxMacOS.cpp)
endif()

target_include_directories(ImageDecoder PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)

target_link_libraries(ImageDecoder PRIVATE imagedecoder_service LibCore LibMain LibSandbox)

if (WIN32)
    ladybird_windows_bin(ImageDecoder CONSOLE)
    # The transport of the crate has handles duplicated through the handle broker of LibIPC.
    target_link_libraries(ImageDecoder PRIVATE LibIPC)
endif()

set_target_properties(ImageDecoder PROPERTIES OUTPUT_NAME ladybird-image)
ladybird_sign_helper_process(ImageDecoder)
