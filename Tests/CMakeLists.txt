if (BUILD_BROWSER_TESTS_ONLY)
    if (ENABLE_GUI_TARGETS)
        add_subdirectory(LibWeb)
        add_subdirectory(LibWebView)
    endif()
    return()
endif()

# WebAssembly code that calls back into tests from below its frames, which tests of more than one library link. Their
# cases of compiled code only pass where the JITs generate code.
if ((APPLE OR LINUX) AND ENABLE_JS_JIT)
    import_rust_crate(MANIFEST_PATH LibWasm/Callback/Cargo.toml CRATE_NAME wasm_callback_test FEATURES allocator)
    if (LINUX)
        # Keep the code's Rust standard library private to each test executable.
        target_link_options(wasm_callback_test INTERFACE "LINKER:--exclude-libs,$<TARGET_FILE_NAME:wasm_callback_test>")
    endif()
endif()

add_subdirectory(AK)
add_subdirectory(LibCore)
add_subdirectory(LibCrypto)
add_subdirectory(LibDatabase)
add_subdirectory(LibDiff)
add_subdirectory(LibDNS)
add_subdirectory(LibGC)
add_subdirectory(LibHTTP)
add_subdirectory(LibIPC)
add_subdirectory(LibJS)
add_subdirectory(LibRegex)
add_subdirectory(LibRequests)
add_subdirectory(LibSandbox)
add_subdirectory(LibTest)
add_subdirectory(LibTextCodec)
add_subdirectory(LibThreading)
add_subdirectory(LibUnicode)
add_subdirectory(LibURL)
add_subdirectory(LibWasm)
add_subdirectory(LibWebSocket)
add_subdirectory(LibXML)
add_subdirectory(RequestServer)
add_subdirectory(Meta)

# FIXME: Provide standalone implementations of the C++ FFI callbacks required by Rust test binaries on Windows.
if (NOT WIN32)
    # The tests of each crate build with what the build builds it with, see test_rust_crate(), and depend on this. These
    # two build apart: the Wasm engine's tests run it without LibGC, unlike the crates that turn on its libgc feature, and
    # Flap is a workspace of its own.
    string(TOUPPER "${RUST_TARGET_TRIPLE}" rust_target_upper)
    string(REPLACE "-" "_" rust_target_upper "${rust_target_upper}")
    set(rust_test_env
        "CARGO_TARGET_${rust_target_upper}_RUSTFLAGS=${RUSTC_TEST_TARGET_FLAGS}"
        "LLVM_LIBC_INCLUDE_DIR=${LLVM_LIBC_INCLUDE_DIR}/llvm-libc"
        "LADYBIRD_PYTHON=${Python3_EXECUTABLE}"
    )
    set(wasm_engine_test_command
        "${CMAKE_COMMAND}" -E env
            ${rust_test_env}
            "LADYBIRD_SIMDUTF_LIBRARY=${rust_simdutf_library}"
            "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/cargo/workspace-tests"
            "${RUST_CARGO}" test
                --manifest-path "${LADYBIRD_SOURCE_DIR}/Cargo.toml"
                --target "${RUST_TARGET_TRIPLE}"
                --all-targets
                --package libwasm_engine
                --package libwasm_jit
    )
    set(flap_test_command
        "${CMAKE_COMMAND}" -E env
            ${rust_test_env}
            "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/cargo/flap-tests"
            "${RUST_CARGO}" test
                --manifest-path "${LADYBIRD_SOURCE_DIR}/Libraries/LibJS/Flap/Cargo.toml"
                --target "${RUST_TARGET_TRIPLE}"
    )

    set(rust_tests_stamp "${CMAKE_CURRENT_BINARY_DIR}/rust-tests.stamp")
    set(rust_tests_depfile "${CMAKE_CURRENT_BINARY_DIR}/rust-tests.d")
    set(rust_tests_merge_depfiles "${LADYBIRD_SOURCE_DIR}/Meta/Generators/merge-cargo-depfiles.py")

    add_custom_command(
        COMMAND ${wasm_engine_test_command} --no-run --quiet
        COMMAND ${flap_test_command} --all-targets --no-run --quiet
        COMMAND
            "${Python3_EXECUTABLE}" "${rust_tests_merge_depfiles}"
            --output "${rust_tests_depfile}"
            --stamp "${rust_tests_stamp}"
            --target "${CMAKE_BINARY_DIR}/cargo/workspace-tests/${RUST_TARGET_TRIPLE}/debug"
            --target "${CMAKE_BINARY_DIR}/cargo/flap-tests/${RUST_TARGET_TRIPLE}/debug"
        COMMAND ${CMAKE_COMMAND} -E touch "${rust_tests_stamp}"
        DEPENDS
            "${rust_tests_merge_depfiles}"
            "${LADYBIRD_SOURCE_DIR}/Cargo.toml"
            "${LADYBIRD_SOURCE_DIR}/Cargo.lock"
            "${LADYBIRD_SOURCE_DIR}/Libraries/LibJS/Flap/Cargo.toml"
            "${LADYBIRD_SOURCE_DIR}/Libraries/LibJS/Flap/Cargo.lock"
            "${LADYBIRD_SOURCE_DIR}/rust-toolchain.toml"
        DEPFILE "${rust_tests_depfile}"
        OUTPUT "${rust_tests_stamp}"
        WORKING_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}"
        COMMENT "Building the Rust tests of the Wasm engine and of Flap"
        COMMAND_EXPAND_LISTS
    )
    add_custom_target(rust-tests ALL DEPENDS "${rust_tests_stamp}")

    add_test(NAME RustWasmEngine COMMAND ${wasm_engine_test_command})
    add_test(NAME Flap COMMAND ${flap_test_command} --lib --bins --tests)
    # cargo test already uses every core.
    set_tests_properties(RustWasmEngine Flap PROPERTIES RUN_SERIAL TRUE)
endif()

if (ENABLE_GUI_TARGETS)
    add_subdirectory(AudioServer)
    add_subdirectory(CameraServer)
    add_subdirectory(Compositor)
    add_subdirectory(LibAudio)
    add_subdirectory(LibCompositing)
    add_subdirectory(LibDevTools)
    add_subdirectory(LibGfx)
    add_subdirectory(LibImageDecoderClient)
    add_subdirectory(LibMedia)
    add_subdirectory(LibFetch)
    add_subdirectory(LibWeb)
    add_subdirectory(LibWebCommon)
    add_subdirectory(LibWebView)
    add_subdirectory(UI)
endif()

if (ENABLE_CLANG_PLUGINS AND CMAKE_CXX_COMPILER_ID MATCHES "Clang$")
    add_subdirectory(ClangPlugins)
endif()
