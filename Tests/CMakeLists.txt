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
    set(rust_test_env
        "CARGO_TARGET_${rust_target_upper}_RUSTFLAGS=${RUSTC_TARGET_FLAGS}"
        "LLVM_LIBC_INCLUDE_DIR=${LLVM_LIBC_INCLUDE_DIR}/llvm-libc"
        "LADYBIRD_PYTHON=${Python3_EXECUTABLE}"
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

    # The unit tests of the RequestServer crate run the service in-process, and so link the C++ libraries that it
    # calls into. A test binary has no sanitizer runtime for libraries that are built with one.
    set(rust_test_exclusions)
    # The MediaServer crate's tests of the C++ it calls into link the libraries of this directory. They are left out
    # when the directory is empty.
    set(rust_test_cpp_library_directory "")
    if (ENABLE_ADDRESS_SANITIZER OR ENABLE_MEMORY_SANITIZER OR ENABLE_THREAD_SANITIZER OR ENABLE_UNDEFINED_SANITIZER)
        list(APPEND rust_test_exclusions --exclude requestserver_service)
    elseif (TARGET LibMediaCodecs)
        set(rust_test_cpp_library_directory "${CMAKE_BINARY_DIR}")
        list(APPEND rust_test_env "LADYBIRD_LIBRARY_DIRECTORY=$<TARGET_FILE_DIR:LibMediaCodecs>")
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
    if (NOT rust_test_exclusions)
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
