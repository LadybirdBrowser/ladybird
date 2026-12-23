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
    string(TOUPPER "${RUST_TARGET_TRIPLE}" rust_target_upper)
    string(REPLACE "-" "_" rust_target_upper "${rust_target_upper}")
    set(rust_test_flags "${RUSTC_TEST_TARGET_FLAGS}")
    set(rust_test_env)
    if (RUST_SANITIZERS)
        # Only the compiler of the build has the sanitizer runtimes that match the C++ libraries. rustc does not use the
        # LLD that it comes with when it is given a compiler to link with, so name the linker as well.
        list(APPEND rust_test_env "CARGO_TARGET_${rust_target_upper}_LINKER=${CMAKE_C_COMPILER}")
        if (LAGOM_USE_LINKER)
            string(APPEND rust_test_flags " -Clink-arg=-fuse-ld=${LAGOM_USE_LINKER}")
        endif()
    endif()
    list(APPEND rust_test_env
        "CARGO_TARGET_${rust_target_upper}_RUSTFLAGS=${rust_test_flags}"
        "LLVM_LIBC_INCLUDE_DIR=${LLVM_LIBC_INCLUDE_DIR}/llvm-libc"
        "LADYBIRD_PYTHON=${Python3_EXECUTABLE}"
        "LADYBIRD_SANITIZERS=${RUST_SANITIZERS}"
    )
    # Test binaries link OpenSSL themselves where libcrypto_rust is asked to; see its build script.
    if (OPENSSL_CRYPTO_LIBRARY)
        list(APPEND rust_test_env "LADYBIRD_OPENSSL_CRYPTO_LIBRARY=${OPENSSL_CRYPTO_LIBRARY}")
    endif()
    # And HarfBuzz where libgfx_rust is asked to; see its build script.
    if (TARGET harfbuzz)
        list(APPEND rust_test_env "LADYBIRD_HARFBUZZ_LIBRARY=$<TARGET_FILE:harfbuzz>")
    endif()
    # And SQLite where libhttp_rust has its disk cache; see its build script.
    if (SQLite3_LIBRARY)
        list(APPEND rust_test_env "LADYBIRD_SQLITE_LIBRARY=${SQLite3_LIBRARY}")
    endif()
    # And libyuv where cameraserver_service converts frames; see its build script.
    list(APPEND rust_test_env "LADYBIRD_LIBYUV_LIBRARY=$<TARGET_LINKER_FILE:yuv>")

    # The tests of the crates excluded here always call into C++.
    set(rust_test_exclusions)
    if (RUST_TESTS_CAN_LINK_CXX_LIBRARIES)
        list(APPEND rust_test_env "LADYBIRD_LIBRARY_DIRECTORY=$<TARGET_LINKER_FILE_DIR:AK>")
    else()
        list(APPEND rust_test_exclusions
            --exclude libdns_rust --exclude libfetch_rust --exclude libwebview_rust --exclude requestserver_service)
    endif()

    # An empty build directory leaves out only the tests that call into C++ in the media and audio crates.
    # FIXME: Run these with the address and undefined behavior sanitizers too.
    set(rust_test_cpp_library_directory "")
    if (RUST_TESTS_CAN_LINK_CXX_LIBRARIES AND TARGET LibMediaCodecs
        AND NOT ENABLE_ADDRESS_SANITIZER AND NOT ENABLE_UNDEFINED_SANITIZER)
        set(rust_test_cpp_library_directory "${CMAKE_BINARY_DIR}")
    endif()
    list(APPEND rust_test_env "LADYBIRD_BUILD_DIRECTORY=${rust_test_cpp_library_directory}")

    # --all-targets leaves out doctests. The workspace has none that run, but scheduling them would still make Cargo
    # compile the plain library of every crate, on top of its unit test binary.
    set(rust_workspace_test_command
        "${CMAKE_COMMAND}" -E env
            ${rust_test_env}
            "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/cargo/workspace-tests"
            "RUST_ECHO_SERVER_ENDPOINT=${CMAKE_CURRENT_BINARY_DIR}/LibIPC/RustEchoServerEndpoint.rs"
            "${RUST_CARGO}" test --workspace
                --manifest-path "${LADYBIRD_SOURCE_DIR}/Cargo.toml"
                --target "${RUST_TARGET_TRIPLE}"
                --all-targets
                ${rust_test_exclusions}
                --exclude libwasm_engine
                --exclude libwasm_jit
    )
    # The Wasm engine's tests run it without LibGC, so they build apart from the crates that turn on its libgc feature.
    set(wasm_engine_test_command
        "${CMAKE_COMMAND}" -E env
            ${rust_test_env}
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
        COMMAND ${rust_workspace_test_command} --no-run --quiet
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
        COMMENT "Building Rust test binaries"
        COMMAND_EXPAND_LISTS
    )
    add_custom_target(rust-tests ALL DEPENDS "${rust_tests_stamp}")
    add_dependencies(rust-tests generate_RustEchoServerEndpoint.h)
    if (RUST_TESTS_CAN_LINK_CXX_LIBRARIES)
        add_dependencies(rust-tests AK LibUnicode LibURL)
    endif()
    if (rust_test_cpp_library_directory)
        add_dependencies(rust-tests LibAudio LibAudioTestSupport LibCore LibMediaCodecs)
    endif()

    add_test(NAME RustWorkspace COMMAND ${rust_workspace_test_command})
    add_test(NAME RustWasmEngine COMMAND ${wasm_engine_test_command})
    add_test(NAME Flap COMMAND ${flap_test_command} --lib --bins --tests)
    # cargo test already uses every core.
    set_tests_properties(RustWorkspace RustWasmEngine Flap PROPERTIES RUN_SERIAL TRUE)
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
