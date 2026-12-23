# Keep the reader and its storage on the system heap, separate from the AK heap under test.
import_rust_crate(MANIFEST_PATH Cargo.toml CRATE_NAME allocation_replay FFI_HEADER RustFFI.h)
add_executable(allocation-replay main.cpp)
target_link_libraries(allocation-replay PRIVATE allocation_replay AK)

test_rust_crate(MANIFEST_PATH Cargo.toml CRATE_NAME allocation_replay)
