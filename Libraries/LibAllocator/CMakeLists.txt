set(allocator_ffi_features)
if (ENABLE_LADYBIRD_ALLOCATOR)
    list(APPEND allocator_ffi_features native-heap)
endif()

test_rust_crate(MANIFEST_PATH FFI/Cargo.toml CRATE_NAME allocator_ffi IN ak_ffi FEATURES ${allocator_ffi_features})

test_rust_crate(
    MANIFEST_PATH Cargo.toml
    CRATE_NAME liballocator
    IN allocation_replay
    TESTS
        address_space
        allocator
        classification
        exit
        global
        inline_vector
        object
        vector
)
