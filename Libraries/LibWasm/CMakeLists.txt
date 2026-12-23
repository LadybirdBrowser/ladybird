include(wasm_spec_tests)

test_rust_crate(MANIFEST_PATH Module/Cargo.toml CRATE_NAME libwasm_module IN wasm_callback_test)
