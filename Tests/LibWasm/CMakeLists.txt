import_js_runtime_program_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME test_wasm)
ladybird_utility(test-wasm SOURCES test-wasm.cpp LIBS test_wasm_libraries LibMain)
set(wasm_test_root "${LADYBIRD_SOURCE_DIR}")
if (INCLUDE_WASM_SPEC_TESTS)
    set(wasm_test_root "${CMAKE_BINARY_DIR}")
endif()
add_test(
    NAME Wasm
    COMMAND test-wasm --show-progress=false "${wasm_test_root}/Libraries/LibWasm/Tests"
)
