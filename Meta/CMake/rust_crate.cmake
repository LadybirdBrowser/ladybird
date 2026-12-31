set_property(GLOBAL PROPERTY JOB_POOLS "${JOB_POOLS};cargo=1")

include(rust_toolchain)

if (NOT WIN32)
    cmake_language(DEFER DIRECTORY "${CMAKE_SOURCE_DIR}" CALL _rust_crate_add_tests)
endif()

# Cargo on Windows ends every process it started when it exits, so the build starts the sccache server that the cargo
# builds share.
set(RUST_COMPILER_CACHE_SERVER "")
if (WIN32 AND RUSTC_WRAPPER MATCHES "sccache")
    add_custom_target(rust_compiler_cache_server
        COMMAND ${CMAKE_COMMAND} "-DSCCACHE=${RUSTC_WRAPPER}" -P "${CMAKE_CURRENT_LIST_DIR}/start_sccache_server.cmake"
        COMMENT "Starting the sccache server"
    )
    set(RUST_COMPILER_CACHE_SERVER rust_compiler_cache_server)
endif()

# LADYBIRD_CARGO_REPLAY builds the Rust crates by running the compiler commands of a recording of cargo's builds, all in
# the one build graph, rather than by running cargo. See Meta/CargoReplay/record.py. It is the default where it is
# supported, which is everywhere but Windows.
set(cargo_replay_default ON)
if (WIN32)
    set(cargo_replay_default OFF)
endif()
option(LADYBIRD_CARGO_REPLAY "Build Rust crates from a recording of cargo's builds rather than with cargo"
    ${cargo_replay_default})
if (LADYBIRD_CARGO_REPLAY)
    if (WIN32)
        message(FATAL_ERROR "LADYBIRD_CARGO_REPLAY isn't supported on Windows")
    endif()
    set(CARGO_REPLAY_DIR "${CMAKE_BINARY_DIR}/cargo/replay")
    file(REMOVE_RECURSE "${CARGO_REPLAY_DIR}/invocations")
    set_property(GLOBAL PROPERTY CARGO_REPLAY_PACKAGES "")
    # CMake writes the rule of a command for the first target of its directory that needs what it makes, and orders
    # the rule after what that target depends on. This target, which depends on nothing, has to be that one.
    add_custom_target(cargo-replay)
    cmake_language(DEFER DIRECTORY "${CMAKE_SOURCE_DIR}" CALL _cargo_replay_generate)
endif()

# Compiler flags shared by Rust libraries, binaries, and tests.
set(RUSTC_TARGET_FLAGS -Dwarnings -Csymbol-mangling-version=v0 ${RUSTC_TARGET_CPU_FLAGS} ${RUSTC_TARGET_FRAME_POINTER_FLAGS})
if (BUILD_SHARED_LIBS)
    list(APPEND RUSTC_TARGET_FLAGS --cfg ladybird_shared_libs)
endif()
if (LADYBIRD_ENABLE_LTO AND LAGOM_USE_LINKER STREQUAL "lld" AND CMAKE_CXX_COMPILER_ID STREQUAL "Clang" AND NOT WIN32)
    # The static libraries of vcpkg are bitcode in such a build, which rustc needs LLD to link.
    list(APPEND RUSTC_TARGET_FLAGS -Clink-arg=-fuse-ld=lld)
    if (RUST_TARGET_TRIPLE STREQUAL "x86_64-unknown-linux-gnu")
        list(APPEND RUSTC_TARGET_FLAGS -Clinker-features=-lld)
    endif()
endif()

# The binaries of build_rust_binary() link none of the instrumented C++ code, and rustc keeps all of the code of an
# instrumented binary, which then names the C++ symbols that WITHOUT_UNREACHED_CXX_SYMBOLS leaves out.
list(JOIN RUSTC_TARGET_FLAGS " " RUSTC_BINARY_TARGET_FLAGS)
list(APPEND RUSTC_TARGET_FLAGS ${RUSTC_TARGET_PGO_FLAGS})
list(JOIN RUSTC_TARGET_FLAGS " " RUSTC_TARGET_FLAGS)

# The sanitizers whose runtime a Rust executable has to link where it links the C++ libraries, separated by commas. The
# instrumented libraries call into it, but the compiler driver only links it into executables.
set(RUST_SANITIZERS "")
if (NOT WIN32)
    if (ENABLE_ADDRESS_SANITIZER)
        list(APPEND RUST_SANITIZERS address)
    endif()
    if (ENABLE_UNDEFINED_SANITIZER)
        list(APPEND RUST_SANITIZERS undefined)
    endif()
endif()
list(JOIN RUST_SANITIZERS "," RUST_SANITIZERS)

# Whether unit tests can call into the C++ libraries. They only link shared libraries, and they are not instrumented,
# which the memory and thread sanitizers need all of a program to be.
set(RUST_TESTS_CAN_LINK_CXX_LIBRARIES ON)
if (NOT BUILD_SHARED_LIBS OR ENABLE_MEMORY_SANITIZER OR ENABLE_THREAD_SANITIZER)
    set(RUST_TESTS_CAN_LINK_CXX_LIBRARIES OFF)
endif()

# Cargo resolves dependencies before rustc sets cfg(test). Let manifests leave out dependencies
# that only the non-test build of a crate needs, even when cargo test builds the whole workspace.
set(RUSTC_TEST_TARGET_FLAGS "${RUSTC_TARGET_FLAGS} --cfg ladybird_unit_tests")

# import_rust_crate(MANIFEST_PATH path/to/Cargo.toml CRATE_NAME name [PANIC_UNWIND] [NO_AK] [NO_DEFAULT_FEATURES]
#                   [SEPARATE_TARGET_DIR] [FEATURES feature...] [KEEP_SYMBOLS symbol...]
#                   [ENVIRONMENT VARIABLE=value...] [GENERATED_SOURCES file...])
#
# Builds a Rust static library crate using cargo and creates an IMPORTED target.
# MANIFEST_PATH is relative to CMAKE_CURRENT_SOURCE_DIR.
# NO_AK imports a crate used by AK itself, without the usual AK dependency and startup hooks.
# NO_DEFAULT_FEATURES builds the crate with only the FEATURES given, without its default ones.
# SEPARATE_TARGET_DIR builds the crate in a separate target directory, outside the cargo job pool.
# ENVIRONMENT sets variables in the environment of cargo, for the build script of the crate to read.
# GENERATED_SOURCES names files the build generates that the crate includes, which have to exist before cargo runs.
# KEEP_SYMBOLS names entry points that only dlsym() reaches. A link only takes the archive members
# something references, and a debug build gives a lone function a member of its own, so these have
# to be asked for or they are left out.
#
# When corrosion supports dependency tracking, we can use corrosion_import_crate() instead of this function. See:
# https://github.com/corrosion-rs/corrosion/issues/206
# https://github.com/corrosion-rs/corrosion/issues/624
function(import_rust_crate)
    cmake_parse_arguments(PARSE_ARGV 0 ARG "PANIC_UNWIND;NO_AK;NO_DEFAULT_FEATURES;SEPARATE_TARGET_DIR" "MANIFEST_PATH;CRATE_NAME;FFI_OUTPUT_DIR;FFI_HEADER" "FEATURES;FFI_HEADERS;KEEP_SYMBOLS;ENVIRONMENT;GENERATED_SOURCES")

    if (NOT ARG_FFI_OUTPUT_DIR)
        set(ARG_FFI_OUTPUT_DIR "${CMAKE_CURRENT_BINARY_DIR}")
    endif()
    set(ffi_headers ${ARG_FFI_HEADERS})
    if (ARG_FFI_HEADER)
        list(APPEND ffi_headers "${ARG_FFI_HEADER}")
    endif()

    set(library_target_dir "")
    if (ARG_SEPARATE_TARGET_DIR)
        set(library_target_dir "${CMAKE_BINARY_DIR}/cargo/${ARG_CRATE_NAME}")
    endif()
    _rust_crate_common_setup(
        MANIFEST_PATH "${ARG_MANIFEST_PATH}"
        CRATE_NAME ${ARG_CRATE_NAME}
        LIBRARY_TARGET_DIR "${library_target_dir}"
        NO_AK "${ARG_NO_AK}"
    )

    # Rust's release profile normally aborts on panic. Crates that parse untrusted input may opt
    # into unwinding so they can contain dependency panics at their FFI boundary.
    if (ARG_PANIC_UNWIND)
        list(APPEND cargo_env "CARGO_PROFILE_RELEASE_PANIC=unwind")
    endif()
    list(APPEND cargo_env ${ARG_ENVIRONMENT})

    set(cargo_feature_flags "")
    if (ARG_NO_DEFAULT_FEATURES)
        list(APPEND cargo_feature_flags "--no-default-features")
    endif()
    if (ARG_FEATURES)
        list(JOIN ARG_FEATURES "," cargo_features)
        list(APPEND cargo_feature_flags "--features=${cargo_features}")
    endif()

    if (WIN32)
        set(output_lib "${cargo_output_dir}/${ARG_CRATE_NAME}.lib")
        set(depfile "${cargo_output_dir}/${ARG_CRATE_NAME}.d")
    else()
        set(output_lib "${cargo_output_dir}/lib${ARG_CRATE_NAME}.a")
        set(depfile "${cargo_output_dir}/lib${ARG_CRATE_NAME}.d")
    endif()

    _rust_crate_save_test_host(${ARG_CRATE_NAME})
    _rust_crate_build_command(OUTPUT "${output_lib}" DEPFILE "${depfile}" BUILD_TARGET ${ARG_CRATE_NAME}-build
        GENERATED_SOURCES ${ARG_GENERATED_SOURCES})

    set(ffi_output "")
    if (ffi_headers)
        _rust_crate_sync_ffi_headers(
            CRATE_NAME ${ARG_CRATE_NAME}
            CARGO_OUTPUT "${output_lib}"
            FFI_OUTPUT_DIR "${ARG_FFI_OUTPUT_DIR}"
            FFI_HEADERS ${ffi_headers}
            OUTPUT_VAR ffi_output
        )
    endif()

    add_custom_target(${ARG_CRATE_NAME}-build DEPENDS "${output_lib}" ${ffi_output})

    add_library(${ARG_CRATE_NAME} STATIC IMPORTED GLOBAL)
    set_target_properties(${ARG_CRATE_NAME} PROPERTIES
            IMPORTED_LOCATION "${output_lib}"
            INTERFACE_INCLUDE_DIRECTORIES "${ARG_FFI_OUTPUT_DIR}"
    )
    # Only links against the crate wait for its archive. Compiles wait for its FFI headers.
    if (ffi_output)
        add_custom_target(${ARG_CRATE_NAME}-ffi-headers DEPENDS ${ffi_output})
        add_dependencies(${ARG_CRATE_NAME} ${ARG_CRATE_NAME}-ffi-headers)
    endif()

    foreach(symbol IN LISTS ARG_KEEP_SYMBOLS)
        if (APPLE)
            target_link_options(${ARG_CRATE_NAME} INTERFACE "LINKER:-u,_${symbol}")
        elseif (WIN32)
            target_link_options(${ARG_CRATE_NAME} INTERFACE "LINKER:/INCLUDE:${symbol}")
        else()
            target_link_options(${ARG_CRATE_NAME} INTERFACE "LINKER:-u,${symbol}")
        endif()
    endforeach()

    if ((LINUX OR BSD) AND BUILD_SHARED_LIBS)
        # Otherwise ELF interposition binds the Rust symbols of every binary to the copy that was loaded first.
        target_link_options(${ARG_CRATE_NAME} INTERFACE "LINKER:--version-script=${CMAKE_CURRENT_FUNCTION_LIST_DIR}/rust_crate_symbols.map")
    endif()

    if (NOT BUILD_SHARED_LIBS)
        # Each staticlib carries its own copy of the Rust standard library and of the crates it shares with others.
        if (MSVC)
            target_link_options(${ARG_CRATE_NAME} INTERFACE LINKER:/FORCE:MULTIPLE)
        elseif (LINUX OR BSD)
            target_link_options(${ARG_CRATE_NAME} INTERFACE LINKER:--allow-multiple-definition)
        endif()
    endif()

    if (ARG_NO_AK)
        add_dependencies(${ARG_CRATE_NAME} ${ARG_CRATE_NAME}-build)
        _rust_crate_link_system_libraries(${ARG_CRATE_NAME})
        return()
    endif()

    add_rust_crate_initializer(${ARG_CRATE_NAME})
    target_link_libraries(${ARG_CRATE_NAME} INTERFACE $<TARGET_OBJECTS:${ARG_CRATE_NAME}_init>)
    _rust_crate_link_runtime_libraries(${ARG_CRATE_NAME})

    # The archive on its own, without the initializer and the kept symbols of the library that imports the crate, for a
    # target that takes a crate the archive bundles out of it.
    add_library(${ARG_CRATE_NAME}_archive STATIC IMPORTED GLOBAL)
    set_target_properties(${ARG_CRATE_NAME}_archive PROPERTIES IMPORTED_LOCATION "${output_lib}")
    add_dependencies(${ARG_CRATE_NAME}_archive ${ARG_CRATE_NAME}-build)
    _rust_crate_link_runtime_libraries(${ARG_CRATE_NAME}_archive)
endfunction()

# The cargo invocation that builds the library of the crate _rust_crate_common_setup() was called for, as the custom
# command that produces OUTPUT with the dependencies cargo lists in DEPFILE. BUILD_TARGET names the target that depends
# on OUTPUT, whose dependencies LADYBIRD_CARGO_REPLAY builds the crate after.
function(_rust_crate_build_command)
    cmake_parse_arguments(PARSE_ARGV 0 ARG "" "OUTPUT;DEPFILE;BUILD_TARGET" "GENERATED_SOURCES")

    if (LADYBIRD_CARGO_REPLAY)
        _cargo_replay_add_invocation(
            PACKAGE ${ARG_CRATE_NAME}
            BUILD_TARGET ${ARG_BUILD_TARGET}
            OUTPUT "${ARG_OUTPUT}"
            ENVIRONMENT ${cargo_env}
            DEPENDS ${ARG_GENERATED_SOURCES}
            COMMAND "${RUST_CARGO}" rustc --lib ${cargo_feature_flags} ${cargo_common_flags}
        )
        return()
    endif()

    add_custom_command(
        OUTPUT "${ARG_OUTPUT}"
        COMMAND ${CMAKE_COMMAND}
            -DLOG=${cargo_output_dir}/cargo-${ARG_CRATE_NAME}.log
            -P "${CMAKE_CURRENT_FUNCTION_LIST_DIR}/run_quiet.cmake"
            --
            ${CMAKE_COMMAND} -E env ${cargo_env} CARGO_TERM_PROGRESS_WHEN=never TERM=dumb
            "${RUST_CARGO}"
                rustc
                --lib
                ${cargo_feature_flags}
                ${cargo_common_flags}
        DEPENDS "${manifest_path}"
            "${workspace_dir}/Cargo.lock" "${workspace_dir}/Cargo.toml"
            "${RUST_RUSTC}" "${CMAKE_SOURCE_DIR}/rust-toolchain.toml"
            ${RUST_COMPILER_CACHE_SERVER}
            "${LADYBIRD_STATIC_FLY_STRINGS}"
            ${ARG_GENERATED_SOURCES}
        DEPFILE "${ARG_DEPFILE}"
        COMMENT "Building Rust crate ${ARG_CRATE_NAME}"
        ${cargo_job_pool}
        COMMAND_EXPAND_LISTS
    )
endfunction()

# Saves a cargo invocation for _cargo_replay_generate() to record. The commands of PACKAGE depend on what BUILD_TARGET
# depends on, and on the files DEPENDS names.
function(_cargo_replay_add_invocation)
    cmake_parse_arguments(PARSE_ARGV 0 ARG "" "PACKAGE;BUILD_TARGET;OUTPUT" "ENVIRONMENT;DEPENDS;COMMAND")

    get_property(packages GLOBAL PROPERTY CARGO_REPLAY_PACKAGES)
    list(LENGTH packages index)
    string(LENGTH "000${index}" length)
    math(EXPR start "${length} - 4")
    string(SUBSTRING "000${index}" ${start} 4 index)
    set_property(GLOBAL APPEND PROPERTY CARGO_REPLAY_PACKAGES "${ARG_PACKAGE}=${ARG_BUILD_TARGET}")

    list(JOIN ARG_ENVIRONMENT "\n" environment)
    list(JOIN ARG_DEPENDS "\n" dependencies)
    list(JOIN ARG_COMMAND "\n" command)
    file(WRITE "${CARGO_REPLAY_DIR}/invocations/${index}.txt"
        "${CMAKE_CURRENT_BINARY_DIR}\n${ARG_OUTPUT}\nenv\n${environment}\ndepends\n${dependencies}\nargs\n${command}\n")
endfunction()

# Records the cargo invocations of the build and adds the commands that build what they would.
function(_cargo_replay_generate)
    set(script_dir "${LADYBIRD_SOURCE_DIR}/Meta/CargoReplay")
    set(records "${CARGO_REPLAY_DIR}/records.jsonl")
    execute_process(
        COMMAND "${Python3_EXECUTABLE}" "${script_dir}/record.py" "${CARGO_REPLAY_DIR}/invocations" "${records}"
            "${CMAKE_BINARY_DIR}"
        RESULT_VARIABLE result
    )
    if (NOT result EQUAL 0)
        message(FATAL_ERROR "Recording the cargo builds failed; -DLADYBIRD_CARGO_REPLAY=OFF builds with cargo")
    endif()
    # What runs the recorded commands, built with the toolchain of the build.
    set(driver "${CARGO_REPLAY_DIR}/driver")
    if (NOT EXISTS "${driver}" OR "${script_dir}/driver.rs" IS_NEWER_THAN "${driver}")
        execute_process(
            COMMAND "${RUST_RUSTC}" --edition=2024 -O "${script_dir}/driver.rs" -o "${driver}"
            WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}"
            RESULT_VARIABLE result
        )
        if (NOT result EQUAL 0)
            message(FATAL_ERROR "Building ${script_dir}/driver.rs failed")
        endif()
    endif()
    execute_process(
        COMMAND "${Python3_EXECUTABLE}" "${script_dir}/generate.py" "${records}" "${CARGO_REPLAY_DIR}/invocations"
            "${CARGO_REPLAY_DIR}/commands.cmake" "${CARGO_REPLAY_DIR}/commands" "${driver}"
            # What a build script that gets it reads.
            "--file-variable=LADYBIRD_STATIC_FLY_STRINGS"
        RESULT_VARIABLE result
    )
    if (NOT result EQUAL 0)
        message(FATAL_ERROR "Generating the commands of the recorded cargo builds failed")
    endif()

    # Changes to what was recorded need recording again: to the manifests, and to a build script beside one, which
    # cargo finds there.
    file(STRINGS "${records}.manifests" manifests)
    file(GLOB scripts "${script_dir}/*.py" "${script_dir}/*.rs")
    set(build_script_globs)
    foreach (manifest IN LISTS manifests)
        get_filename_component(manifest_dir "${manifest}" DIRECTORY)
        list(APPEND build_script_globs "${manifest_dir}/build.rs")
    endforeach()
    file(GLOB build_scripts CONFIGURE_DEPENDS ${build_script_globs})
    set_property(DIRECTORY "${CMAKE_SOURCE_DIR}" APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS
        ${manifests} ${scripts} "${CMAKE_SOURCE_DIR}/Cargo.lock" "${CMAKE_SOURCE_DIR}/rust-toolchain.toml")

    include("${CARGO_REPLAY_DIR}/commands.cmake")

    # A package whose build target depends on others, for what they generate that the package reads, gets a target
    # of its own for its commands, which orders all of its commands after what it depends on.
    set(packages_with_dependencies "")
    get_property(invocations GLOBAL PROPERTY CARGO_REPLAY_PACKAGES)
    foreach(entry IN LISTS invocations)
        string(REPLACE "=" ";" entry "${entry}")
        list(GET entry 0 package)
        list(GET entry 1 build_target)
        # The builds of test binaries order only those after what they link; see _rust_crate_add_tests().
        if (build_target STREQUAL "NONE")
            continue()
        endif()
        get_target_property(dependencies ${build_target} MANUALLY_ADDED_DEPENDENCIES)
        if (dependencies AND CARGO_REPLAY_OUTPUTS_${package})
            add_custom_target(cargo-replay-${package})
            add_dependencies(cargo-replay-${package} ${dependencies})
            target_sources(cargo-replay-${package} PRIVATE ${CARGO_REPLAY_OUTPUTS_${package}})
            list(APPEND packages_with_dependencies ${package})
        endif()
    endforeach()
    foreach(package IN LISTS CARGO_REPLAY_PACKAGE_NAMES)
        if (NOT package IN_LIST packages_with_dependencies)
            target_sources(cargo-replay PRIVATE ${CARGO_REPLAY_OUTPUTS_${package}})
        endif()
    endforeach()
endfunction()

# add_rust_crate_initializer(crate)
#
# Defines the object library <crate>_init, whose one object sets up the panic hook and the demangler of the crate in
# whatever links the object. import_rust_crate() defines it for the crate it imports; a target that takes a crate out
# of the archive of another import defines it for that crate.
function(add_rust_crate_initializer crate)
    set(RUST_CRATE_NAME ${crate})
    configure_file("${CMAKE_CURRENT_FUNCTION_LIST_DIR}/RustCrateInit.cpp.in"
        "${CMAKE_CURRENT_BINARY_DIR}/${crate}_init.cpp" @ONLY)

    # A static library only links in the objects that something references, and nothing references the initializer.
    # Putting its object on the link line runs it in whatever executable or shared library links the crate.
    add_library(${crate}_init OBJECT "${CMAKE_CURRENT_BINARY_DIR}/${crate}_init.cpp")
endfunction()

# What whatever links a Rust static library links with it.
function(_rust_crate_link_runtime_libraries target)
    # Rust allocations go through AK so allocator overrides also apply across the FFI boundary.
    target_link_libraries(${target} INTERFACE AK)
    _rust_crate_link_system_libraries(${target})
endfunction()

function(_rust_crate_link_system_libraries target)
    # Rust staticlibs bundle the standard library, which on Windows depends on system libraries.
    if (WIN32)
        target_link_libraries(${target} INTERFACE kernel32 ntdll Ws2_32 userenv)
    endif()
endfunction()

# _rust_crate_sync_ffi_headers(CRATE_NAME name CARGO_OUTPUT path FFI_OUTPUT_DIR dir FFI_HEADERS header...
#                              OUTPUT_VAR var)
#
# Copies the FFI headers that the build script of CRATE_NAME writes into FFI_OUTPUT_DIR once CARGO_OUTPUT, the library
# of the cargo invocation that runs the build script, is built, and returns the copies in OUTPUT_VAR.
function(_rust_crate_sync_ffi_headers)
    cmake_parse_arguments(PARSE_ARGV 0 ARG "" "CRATE_NAME;CARGO_OUTPUT;FFI_OUTPUT_DIR;OUTPUT_VAR" "FFI_HEADERS")

    get_filename_component(cargo_output_dir "${ARG_CARGO_OUTPUT}" DIRECTORY)
    set(out_dir_file "")
    if (LADYBIRD_CARGO_REPLAY)
        set(out_dir_file "${ARG_CARGO_OUTPUT}.out-dir")
    endif()
    set(ffi_output "")
    set(sync_ffi_header_commands "")
    foreach(ffi_header IN LISTS ARG_FFI_HEADERS)
        list(APPEND ffi_output "${ARG_FFI_OUTPUT_DIR}/${ffi_header}")
        list(APPEND sync_ffi_header_commands
            COMMAND
                ${CMAKE_COMMAND}
                    -DCARGO_BUILD_SCRIPT_DIR=${cargo_output_dir}/build
                    -DCARGO_OUT_DIR_FILE=${out_dir_file}
                    -DCRATE_NAME=${ARG_CRATE_NAME}
                    -DFFI_HEADER=${ffi_header}
                    -DFFI_OUTPUT_DIR=${ARG_FFI_OUTPUT_DIR}
                    -P "${CMAKE_CURRENT_FUNCTION_LIST_DIR}/sync_rust_ffi_header.cmake"
        )
    endforeach()

    # Keep Cargo's output separate from copy_if_different outputs. If they share an edge, Ninja's restat timestamp
    # may predate files generated by build.rs and listed in the Cargo depfile, causing the crate to be incorrectly
    # considered dirty on the next build.
    add_custom_command(
        OUTPUT ${ffi_output}
        ${sync_ffi_header_commands}
        DEPENDS "${ARG_CARGO_OUTPUT}" ${out_dir_file}
        COMMAND_EXPAND_LISTS
    )
    set(${ARG_OUTPUT_VAR} ${ffi_output} PARENT_SCOPE)
endfunction()

# generate_rust_ffi_headers(MANIFEST_PATH path/to/Cargo.toml CRATE_NAME name FFI_OUTPUT_DIR dir FFI_HEADERS header...)
#
# Builds a crate whose build script writes FFI headers, and nothing else links, and copies the headers into
# FFI_OUTPUT_DIR by the target <name>-ffi-headers, which whatever compiles against them depends on. Such a crate lets
# the C++ that includes the headers of a large crate wait for the headers alone rather than for the crate. It is built
# in the directory of the crates import_rust_crate() builds, so it shares their builds of its dependencies.
function(generate_rust_ffi_headers)
    cmake_parse_arguments(PARSE_ARGV 0 ARG "" "MANIFEST_PATH;CRATE_NAME;FFI_OUTPUT_DIR" "FFI_HEADERS")

    _rust_crate_common_setup(
        MANIFEST_PATH "${ARG_MANIFEST_PATH}"
        CRATE_NAME ${ARG_CRATE_NAME}
    )
    set(cargo_feature_flags "")
    set(output_lib "${cargo_output_dir}/lib${ARG_CRATE_NAME}.rlib")
    _rust_crate_build_command(OUTPUT "${output_lib}" DEPFILE "${cargo_output_dir}/lib${ARG_CRATE_NAME}.d"
        BUILD_TARGET ${ARG_CRATE_NAME}-ffi-headers)

    _rust_crate_sync_ffi_headers(
        CRATE_NAME ${ARG_CRATE_NAME}
        CARGO_OUTPUT "${output_lib}"
        FFI_OUTPUT_DIR "${ARG_FFI_OUTPUT_DIR}"
        FFI_HEADERS ${ARG_FFI_HEADERS}
        OUTPUT_VAR ffi_output
    )
    add_custom_target(${ARG_CRATE_NAME}-ffi-headers DEPENDS ${ffi_output})
endfunction()

# build_rust_binary(MANIFEST_PATH path/to/Cargo.toml CRATE_NAME name BINARY_NAME name OUTPUT_PATH_VAR var
#                   [IMPORT_LIBRARIES target...] [WITHOUT_UNREACHED_CXX_SYMBOLS])
#
# Builds a Rust binary crate target using cargo and exposes the copied binary path through OUTPUT_PATH_VAR.
# IMPORT_LIBRARIES names the C++ libraries that the crates of the binary link by name on Windows when they are DLLs,
# which the build makes first and whose import libraries the linker then finds.
# WITHOUT_UNREACHED_CXX_SYMBOLS is for a binary that links crates whose C++ symbols it defines only where its code
# reaches them. The Unix linkers drop the code that names the others before they look for them, and MSVC has to be
# told to go on without them.
function(build_rust_binary)
    cmake_parse_arguments(PARSE_ARGV 0 ARG "WITHOUT_UNREACHED_CXX_SYMBOLS" "MANIFEST_PATH;CRATE_NAME;BINARY_NAME;OUTPUT_NAME;OUTPUT_PATH_VAR" "FEATURES;IMPORT_LIBRARIES")

    if (NOT ARG_OUTPUT_NAME)
        set(ARG_OUTPUT_NAME "${ARG_BINARY_NAME}")
    endif()

    _rust_crate_common_setup(
        MANIFEST_PATH "${ARG_MANIFEST_PATH}"
        CRATE_NAME ${ARG_CRATE_NAME}
        TARGET_DIR "${CMAKE_BINARY_DIR}/cargo/binaries/${ARG_BINARY_NAME}"
        BINARY
    )

    set(cargo_feature_flags "")
    if (ARG_FEATURES)
        list(JOIN ARG_FEATURES "," cargo_features)
        list(APPEND cargo_feature_flags "--features=${cargo_features}")
    endif()

    # NB: These go to rustc as arguments of their own, so that a directory with a space in its name stays one.
    set(import_libraries "")
    set(import_library_flags "")
    if (WIN32 AND BUILD_SHARED_LIBS)
        set(import_libraries ${ARG_IMPORT_LIBRARIES})
        foreach(library IN LISTS import_libraries)
            list(APPEND import_library_flags "-Lnative=$<TARGET_LINKER_FILE_DIR:${library}>")
        endforeach()
    endif()
    if (MSVC AND ARG_WITHOUT_UNREACHED_CXX_SYMBOLS)
        list(TRANSFORM cargo_env APPEND " -Clink-arg=/FORCE:UNRESOLVED" REGEX "^CARGO_TARGET_.*_RUSTFLAGS=")
    endif()

    set(cargo_binary "${cargo_output_dir}/${ARG_BINARY_NAME}${CMAKE_EXECUTABLE_SUFFIX}")
    set(depfile "${cargo_output_dir}/${ARG_BINARY_NAME}.d")
    set(output_binary "${CMAKE_BINARY_DIR}/bin/${ARG_OUTPUT_NAME}${CMAKE_EXECUTABLE_SUFFIX}")

    if (LADYBIRD_CARGO_REPLAY)
        _cargo_replay_add_invocation(
            PACKAGE ${ARG_CRATE_NAME}
            BUILD_TARGET ${ARG_BINARY_NAME}-build
            OUTPUT "${cargo_binary}"
            ENVIRONMENT ${cargo_env}
            DEPENDS ${import_libraries}
            COMMAND "${RUST_CARGO}" rustc --bin ${ARG_BINARY_NAME} ${cargo_feature_flags} ${cargo_common_flags}
                ${import_library_flags}
        )
    else()
        add_custom_command(
            OUTPUT "${cargo_binary}"
            COMMAND ${CMAKE_COMMAND}
                -DLOG=${cargo_output_dir}/cargo-${ARG_CRATE_NAME}.log
                -P "${CMAKE_CURRENT_FUNCTION_LIST_DIR}/run_quiet.cmake"
                --
                ${CMAKE_COMMAND} -E env ${cargo_env} CARGO_TERM_PROGRESS_WHEN=never TERM=dumb
                "${RUST_CARGO}"
                    rustc
                    --bin ${ARG_BINARY_NAME}
                    ${cargo_feature_flags}
                    ${cargo_common_flags}
                    ${import_library_flags}
            DEPENDS "${manifest_path}"
                "${workspace_dir}/Cargo.lock" "${workspace_dir}/Cargo.toml"
                "${RUST_RUSTC}" "${CMAKE_SOURCE_DIR}/rust-toolchain.toml"
                ${RUST_COMPILER_CACHE_SERVER}
                "${LADYBIRD_STATIC_FLY_STRINGS}"
                ${import_libraries}
            DEPFILE "${depfile}"
            COMMENT "Building Rust binary ${ARG_BINARY_NAME}"
            JOB_POOL cargo
            COMMAND_EXPAND_LISTS
        )
    endif()

    # See the corresponding comment in import_rust_crate(). In addition to avoiding misleading restat timestamps, this
    # lets copy_if_different suppress downstream rebuilds when Cargo recreates an identical binary.
    add_custom_command(
        OUTPUT "${output_binary}"
        COMMAND ${CMAKE_COMMAND} -E copy_if_different "${cargo_binary}" "${output_binary}"
        DEPENDS "${cargo_binary}"
    )

    add_custom_target(${ARG_BINARY_NAME}-build DEPENDS "${output_binary}")

    if (ARG_OUTPUT_PATH_VAR)
        set(${ARG_OUTPUT_PATH_VAR} "${output_binary}" PARENT_SCOPE)
    endif()
endfunction()

# test_rust_crate(MANIFEST_PATH path/to/Cargo.toml CRATE_NAME name [IN crate] [LINKS_AK] [FEATURES feature...]
<<<<<<< HEAD
#                 [ENVIRONMENT VARIABLE=value...] [DEPENDS target...])
=======
#                 [ENVIRONMENT VARIABLE=value...] [DEPENDS target...] [TESTS name...] [EXAMPLES name...] [DELAY_LOAD dll...])
>>>>>>> f29b30d44 (LibMediaCodecs: Make Media Foundation optional on Windows)
#
# Builds the unit tests of the crate, and the tests and examples of its package, and has ctest run the tests. They are
# built in the target directory, and with the environment and the features, that import_rust_crate() builds the crate
# with, or the crate IN names, whose graph holds this one. cargo then builds no crate for the tests that the library
# built already, but the test binaries themselves: a test build of the whole workspace, as `cargo test` makes, builds
# every crate apart from the libraries. FEATURES names the features of the tests that call into the C++ of the build,
# which link its libraries; DEPENDS names the targets they link. LINKS_AK is for a crate whose tests call functions of
# the ak crate that C++ implements, which builds whose tests can't link the C++ libraries leave out.
#
# That needs the libraries as shared ones, which the test binaries link, and no sanitizer, whose runtime they lack.
# Other builds build the tests apart, as cargo test would. With the address and undefined behavior sanitizers, those
# link the libraries with the sanitizers' runtimes; other builds leave out the tests that call into the C++.
#
# The tests abort on a panic as the libraries do, which a stable rustc builds only with -Zpanic-abort-tests, and so
# with RUSTC_BOOTSTRAP for that one rustc: unwinding would build each crate below them again. They have debug
# assertions where the libraries don't, which only the test binaries get.
function(test_rust_crate)
<<<<<<< HEAD
    cmake_parse_arguments(PARSE_ARGV 0 ARG "LINKS_AK" "MANIFEST_PATH;CRATE_NAME;IN" "FEATURES;ENVIRONMENT;DEPENDS")
=======
    cmake_parse_arguments(PARSE_ARGV 0 ARG "LINKS_AK" "MANIFEST_PATH;CRATE_NAME;IN" "FEATURES;ENVIRONMENT;DEPENDS;TESTS;EXAMPLES;DELAY_LOAD")
>>>>>>> f29b30d44 (LibMediaCodecs: Make Media Foundation optional on Windows)
    if (ARG_LINKS_AK AND NOT RUST_TESTS_CAN_LINK_CXX_LIBRARIES)
        return()
    endif()
    if (WIN32)
        foreach (library IN LISTS ARG_DELAY_LOAD)
            string(APPEND RUSTC_TEST_TARGET_FLAGS " -Clink-arg=/DELAYLOAD:${library} -Clink-arg=delayimp.lib")
        endforeach()
        # A crate's tests built apart from its library have its features, as without the default ones, where only the
        # crate's own library was imported.
        set(feature_flags)
        if (NOT ARG_IN)
            get_property(feature_flags GLOBAL PROPERTY RUST_TEST_HOST_${ARG_CRATE_NAME}_FEATURES)
        endif()
        _rust_crate_cargo_test_target(MANIFEST_PATH "${ARG_MANIFEST_PATH}" CRATE_NAME ${ARG_CRATE_NAME}
            FEATURE_FLAGS ${feature_flags} FEATURES ${ARG_FEATURES} ENVIRONMENT ${ARG_ENVIRONMENT}
            DEPENDS ${ARG_DEPENDS})
        return()
    endif()
    if (NOT ARG_IN)
        set(ARG_IN ${ARG_CRATE_NAME})
    endif()

    set(prefix RUST_TEST_${ARG_CRATE_NAME})
    file(REAL_PATH "${ARG_MANIFEST_PATH}" manifest BASE_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")
    set_property(GLOBAL APPEND PROPERTY RUST_TESTS ${ARG_CRATE_NAME})
    set_property(GLOBAL PROPERTY ${prefix}_MANIFEST "${manifest}")
    set_property(GLOBAL PROPERTY ${prefix}_HOST ${ARG_IN})
    set_property(GLOBAL PROPERTY ${prefix}_FEATURES ${ARG_FEATURES})
    set_property(GLOBAL PROPERTY ${prefix}_LINKS_AK ${ARG_LINKS_AK})
    set_property(GLOBAL PROPERTY ${prefix}_ENVIRONMENT ${ARG_ENVIRONMENT})
    set_property(GLOBAL APPEND PROPERTY ${prefix}_DEPENDS ${ARG_DEPENDS})

endfunction()

# add_rust_test_dependencies(crate target...)
#
# Has the tests of the crate, which test_rust_crate() adds once the whole build is configured, depend on the targets.
function(add_rust_test_dependencies crate)
    if (TARGET ${crate}-test)
        add_dependencies(${crate}-test ${ARGN})
    else()
        set_property(GLOBAL APPEND PROPERTY RUST_TEST_${crate}_DEPENDS ${ARGN})
    endif()
endfunction()

# The file of the library target, which an imported one names before CMake generates the build, as recording the
# builds of LADYBIRD_CARGO_REPLAY needs.
function(_rust_crate_library_file target out_var)
    set(file "$<TARGET_LINKER_FILE:${target}>")
    get_target_property(imported ${target} IMPORTED)
    if (imported)
        string(TOUPPER "${CMAKE_BUILD_TYPE}" config)
        foreach(property IMPORTED_LOCATION_${config} IMPORTED_LOCATION_RELEASE IMPORTED_LOCATION)
            get_target_property(location ${target} ${property})
            if (location)
                set(file "${location}")
                break()
            endif()
        endforeach()
    endif()
    set(${out_var} "${file}" PARENT_SCOPE)
endfunction()

# Saves how import_rust_crate() builds the crate, for test_rust_crate().
function(_rust_crate_save_test_host crate)
    set_property(GLOBAL PROPERTY RUST_TEST_HOST_${crate}_ENVIRONMENT "${cargo_env}")
    set_property(GLOBAL PROPERTY RUST_TEST_HOST_${crate}_FEATURES "${cargo_feature_flags}")
    set_property(GLOBAL PROPERTY RUST_TEST_HOST_${crate}_TARGET_DIR "${cargo_target_dir}")
    set_property(GLOBAL PROPERTY RUST_TEST_HOST_${crate}_JOB_POOL "${cargo_job_pool}")
endfunction()

# The tests of every crate test_rust_crate() was called for, once the crates they are built with are all imported.
function(_rust_crate_add_tests)
    get_property(crates GLOBAL PROPERTY RUST_TESTS)
    if (NOT crates OR BUILD_BROWSER_TESTS_ONLY)
        return()
    endif()

    set(share_builds FALSE)
    if (BUILD_SHARED_LIBS AND NOT ENABLE_ADDRESS_SANITIZER AND NOT ENABLE_MEMORY_SANITIZER
        AND NOT ENABLE_THREAD_SANITIZER AND NOT ENABLE_UNDEFINED_SANITIZER)
        set(share_builds TRUE)
    endif()

    # NB: Every test build has the same of these, which the build scripts of what only tests build read: a build in one
    #     target directory reuses a crate only where all of what it was built from is the same.
    # NB: cargo takes -Zpanic-abort-tests only where it thinks itself nightly, and the rustc of a test binary only with
    #     RUSTC_BOOTSTRAP, which rustc-for-tests.sh gives that one alone; see there. The channel override is cargo's
    #     own, for its tests, and unlike RUSTC_BOOTSTRAP no build script looks for it.
    set(test_environment
        __CARGO_TEST_CHANNEL_OVERRIDE_DO_NOT_USE_THIS=nightly
        "RUSTC_WRAPPER=${LADYBIRD_SOURCE_DIR}/Meta/Generators/rustc-for-tests.sh"
        "LADYBIRD_TEST_RUSTC_WRAPPER=${RUSTC_WRAPPER}"
    )
    if (TARGET harfbuzz)
        _rust_crate_library_file(harfbuzz harfbuzz_library)
        list(APPEND test_environment "LADYBIRD_HARFBUZZ_LIBRARY=${harfbuzz_library}")
    endif()
    if (OPENSSL_CRYPTO_LIBRARY)
        list(APPEND test_environment "LADYBIRD_OPENSSL_CRYPTO_LIBRARY=${OPENSSL_CRYPTO_LIBRARY}")
    endif()
    if (SQLite3_LIBRARY)
        list(APPEND test_environment "LADYBIRD_SQLITE_LIBRARY=${SQLite3_LIBRARY}")
    endif()
    if (TARGET yuv)
        _rust_crate_library_file(yuv yuv_library)
        list(APPEND test_environment "LADYBIRD_LIBYUV_LIBRARY=${yuv_library}")
    endif()
    # The tests that call into the C++ of the build, of the crates that ask for test-support, link the libraries here.
    # Where they can't, an empty directory leaves those tests out, as a dev-dependency can ask for the feature anyway.
    # With the address and undefined behavior sanitizers, the tests link the libraries with the runtimes of the
    # sanitizers, which only the compiler of the build has, and the linker it uses. The Rust code isn't instrumented,
    # but the C++ it calls is.
    # FIXME: Run the tests of the media and audio crates that call into C++ with those sanitizers too.
    set(sanitizer_link_flags "")
    if (share_builds)
        list(APPEND test_environment "LADYBIRD_BUILD_DIRECTORY=${CMAKE_BINARY_DIR}"
            "LADYBIRD_LIBRARY_DIRECTORY=${CMAKE_LIBRARY_OUTPUT_DIRECTORY}")
    elseif (RUST_TESTS_CAN_LINK_CXX_LIBRARIES)
        list(APPEND test_environment "LADYBIRD_BUILD_DIRECTORY="
            "LADYBIRD_LIBRARY_DIRECTORY=${CMAKE_LIBRARY_OUTPUT_DIRECTORY}" "LADYBIRD_SANITIZERS=${RUST_SANITIZERS}")
        if (RUST_SANITIZERS)
            set(sanitizer_link_flags "-Clinker=${CMAKE_C_COMPILER}")
            if (LAGOM_USE_LINKER)
                list(APPEND sanitizer_link_flags "-Clink-arg=-fuse-ld=${LAGOM_USE_LINKER}")
            endif()
        endif()
    else()
        list(APPEND test_environment "LADYBIRD_BUILD_DIRECTORY=" "LADYBIRD_LIBRARY_DIRECTORY=")
    endif()

    # The profiles of the tests and the examples, which build the crates below them as the libraries' does: the test and
    # bench profiles inherit dev and release. The test profile has less debug information than dev, which it would
    # build every crate again for.
    string(TOUPPER "${CMAKE_BUILD_TYPE}" build_type)
    if (build_type STREQUAL "DEBUG")
        set(test_profile test)
        set(example_profile dev)
        list(APPEND test_environment CARGO_PROFILE_TEST_DEBUG=true)
    else()
        set(test_profile bench)
        set(example_profile release)
    endif()

    # The test binaries find the libraries of the build and of vcpkg where they are, as cargo test would have them, and
    # the linker what those load.
    set(rpaths "-Clink-arg=-Wl,-rpath,${CMAKE_LIBRARY_OUTPUT_DIRECTORY}")
    if (VCPKG_INSTALLED_DIR AND VCPKG_TARGET_TRIPLET)
        if (build_type STREQUAL "DEBUG")
            list(APPEND rpaths "-Clink-arg=-Wl,-rpath,${VCPKG_INSTALLED_DIR}/${VCPKG_TARGET_TRIPLET}/debug/lib")
        endif()
        list(APPEND rpaths "-Clink-arg=-Wl,-rpath,${VCPKG_INSTALLED_DIR}/${VCPKG_TARGET_TRIPLET}/lib")
    endif()

    foreach(crate IN LISTS crates)
        set(prefix RUST_TEST_${crate})
        foreach(field MANIFEST HOST FEATURES ENVIRONMENT DEPENDS LINKS_AK)
            get_property(${field} GLOBAL PROPERTY ${prefix}_${field})
        endforeach()
        get_property(imported GLOBAL PROPERTY RUST_TEST_HOST_${HOST}_TARGET_DIR SET)
        if (NOT share_builds)
            set(imported FALSE)
            if (NOT RUST_TESTS_CAN_LINK_CXX_LIBRARIES)
                set(FEATURES "")
            endif()
        endif()
        if (imported)
            get_property(cargo_env GLOBAL PROPERTY RUST_TEST_HOST_${HOST}_ENVIRONMENT)
            get_property(target_dir GLOBAL PROPERTY RUST_TEST_HOST_${HOST}_TARGET_DIR)
            get_property(job_pool GLOBAL PROPERTY RUST_TEST_HOST_${HOST}_JOB_POOL)
            set(feature_flags "")
            if (HOST STREQUAL crate)
                get_property(feature_flags GLOBAL PROPERTY RUST_TEST_HOST_${HOST}_FEATURES)
            endif()
        else()
            # In a target directory of their own. NB: Set up here, where variables that the build sets for all of it,
            #     such as LADYBIRD_STATIC_FLY_STRINGS, are.
            file(RELATIVE_PATH manifest_path "${CMAKE_CURRENT_SOURCE_DIR}" "${MANIFEST}")
            _rust_crate_common_setup(
                MANIFEST_PATH "${manifest_path}"
                CRATE_NAME ${crate}
                TARGET_DIR "${CMAKE_BINARY_DIR}/cargo/tests/${crate}"
            )
            # The tests are built with how the crate is built, as to its profile, such as a crate that unwinds.
            get_property(host_environment GLOBAL PROPERTY RUST_TEST_HOST_${HOST}_ENVIRONMENT)
            list(FILTER host_environment INCLUDE REGEX "^CARGO_PROFILE_")
            list(APPEND cargo_env ${host_environment})
            set(target_dir "${cargo_target_dir}")
            set(job_pool "")
            set(feature_flags "")
        endif()
        # Crates built to take what AK defines from it, as those of the libraries are, need it in the test binaries.
        # NB: Last, after the binary's own Rust standard library: AK's holds one as well, which macOS's linker would
        #     otherwise bind the binary's calls to, where a panic doesn't reach the test harness's hook.
        set(link_ak "")
        if ("LADYBIRD_LINKS_AK=1" IN_LIST cargo_env OR LINKS_AK)
            get_target_property(ak_name AK OUTPUT_NAME)
            set(link_ak "-Clink-arg=-L${CMAKE_LIBRARY_OUTPUT_DIRECTORY}" "-Clink-arg=-l${ak_name}")
        endif()
        if (FEATURES)
            list(JOIN FEATURES "," features)
            list(APPEND feature_flags "--features=${features}")
        endif()
        get_filename_component(package_dir "${MANIFEST}" DIRECTORY)
        set(workspace_dir "${package_dir}")
        while(NOT EXISTS "${workspace_dir}/Cargo.lock")
            get_filename_component(parent "${workspace_dir}" DIRECTORY)
            if (parent STREQUAL workspace_dir)
                message(FATAL_ERROR "${MANIFEST} is in no workspace with a Cargo.lock")
            endif()
            set(workspace_dir "${parent}")
        endwhile()

        # The unit tests, the tests of tests/, which cargo finds as these, and the examples, which are only built.
        set(targets "lib:${crate}")
        file(GLOB integration_tests LIST_DIRECTORIES false CONFIGURE_DEPENDS
            "${package_dir}/tests/*.rs" "${package_dir}/tests/*/main.rs")
        foreach(test IN LISTS integration_tests)
            string(REGEX REPLACE "^.*/tests/([^/]+)(\\.rs|/main\\.rs)$" "\\1" name "${test}")
            list(APPEND targets "test:${name}")
        endforeach()
        file(GLOB examples LIST_DIRECTORIES false CONFIGURE_DEPENDS
            "${package_dir}/examples/*.rs" "${package_dir}/examples/*/main.rs")
        foreach(example IN LISTS examples)
            string(REGEX REPLACE "^.*/examples/([^/]+)(\\.rs|/main\\.rs)$" "\\1" name "${example}")
            list(APPEND targets "example:${name}")
        endforeach()

        set(binaries "")
        set(tests "")
        foreach(target IN LISTS targets)
            string(REPLACE ":" ";" target "${target}")
            list(GET target 0 kind)
            list(GET target 1 name)
            set(binary "${CMAKE_BINARY_DIR}/cargo/test-binaries/${crate}/${kind}-${name}")
            set(target_features ${feature_flags})
            if (kind STREQUAL "example")
                # NB: Examples are only built, to keep them building, and as programs of their own, without what the
                #     library is built with, such as the allocator, which one of them replaces.
                set(selection --profile ${example_profile} --example ${name})
                set(rustc_flags ${rpaths} ${sanitizer_link_flags} ${link_ak})
                set(target_features "")
            else()
                if (kind STREQUAL "lib")
                    set(selection -Zpanic-abort-tests --profile ${test_profile} --lib)
                else()
                    set(selection -Zpanic-abort-tests --profile ${test_profile} --test ${name})
                endif()
                # NB: Code that only what the tests leave out uses, as cfg(not(test)) does, isn't dead, and an
                #     expectation of dead code, which the build of the library checks, then goes unmet. Aborting on
                #     a panic leaves out the unwind tables on some targets, such as macOS's, which the tests that walk
                #     the stack read.
                set(rustc_flags -Cdebug-assertions=on -Cforce-unwind-tables=yes -Adead_code
                    -Aunfulfilled_lint_expectations ${rpaths} ${sanitizer_link_flags} ${link_ak})
                list(APPEND tests "${kind}-${name}:${binary}")
            endif()
            if (LADYBIRD_CARGO_REPLAY)
                # The libraries the test binary links, by their files, which only it waits for.
                set(library_files "")
                foreach(dependency IN ITEMS AK ${DEPENDS})
                    get_target_property(type ${dependency} TYPE)
                    if (type MATCHES "LIBRARY$")
                        list(APPEND library_files "$<TARGET_LINKER_FILE:${dependency}>")
                    endif()
                endforeach()
                _cargo_replay_add_invocation(
                    PACKAGE ${crate}
                    BUILD_TARGET NONE
                    OUTPUT "${binary}"
                    ENVIRONMENT ${cargo_env} ${test_environment} ${ENVIRONMENT}
                    DEPENDS ${library_files}
                    COMMAND "${RUST_CARGO}" rustc ${selection} ${target_features} "--target=${RUST_TARGET_TRIPLE}"
                        --package ${crate} --manifest-path "${MANIFEST}" --target-dir "${target_dir}" -- ${rustc_flags}
                )
                list(APPEND binaries "${binary}")
                continue()
            endif()
            add_custom_command(
                OUTPUT "${binary}"
                COMMAND ${CMAKE_COMMAND} -E env ${cargo_env} ${test_environment} ${ENVIRONMENT}
                    CARGO_TERM_PROGRESS_WHEN=never TERM=dumb
                    "${Python3_EXECUTABLE}" "${LADYBIRD_SOURCE_DIR}/Meta/Generators/build-rust-test.py"
                        --output "${binary}" --depfile "${binary}.d" --target ${name} --kind ${kind}
                        --workspace "${workspace_dir}"
                        --
                        "${RUST_CARGO}" rustc ${selection} ${target_features}
                            "--target=${RUST_TARGET_TRIPLE}" --package ${crate} --manifest-path "${MANIFEST}"
                            --target-dir "${target_dir}" --message-format=json-render-diagnostics --quiet
                            -- ${rustc_flags}
                DEPENDS "${MANIFEST}" "${workspace_dir}/Cargo.lock" "${workspace_dir}/Cargo.toml"
                    "${RUST_RUSTC}" "${CMAKE_SOURCE_DIR}/rust-toolchain.toml"
                    "${LADYBIRD_SOURCE_DIR}/Meta/Generators/build-rust-test.py"
                    "${LADYBIRD_SOURCE_DIR}/Meta/Generators/rustc-for-tests.sh"
                DEPFILE "${binary}.d"
                COMMENT "Building Rust ${kind} ${name} of ${crate} for testing"
                ${job_pool}
                COMMAND_EXPAND_LISTS
                VERBATIM
            )
            list(APPEND binaries "${binary}")
        endforeach()

        add_custom_target(${crate}-test-binaries DEPENDS ${binaries})
        add_dependencies(${crate}-test-binaries AK ${DEPENDS})
        # The test build reuses what the library's build made; it would make the same, and then the library's that.
        if (TARGET ${HOST}-build)
            add_dependencies(${crate}-test-binaries ${HOST}-build)
        endif()
        if (TARGET rust-tests)
            add_dependencies(rust-tests ${crate}-test-binaries)
        endif()

        set(run_commands "")
        foreach(test IN LISTS tests)
            string(REPLACE ":" ";" test "${test}")
            list(GET test 0 name)
            list(GET test 1 binary)
            set(run "${binary}")
            if (APPLE)
                # cargo test raises the limit on open files, which on macOS is too low for some of the tests. CMake
                # would split the command at a semicolon.
                set(run /bin/sh -c "ulimit -n 10240 2>/dev/null || true && exec \"$0\"" "${binary}")
            endif()
            add_test(NAME Rust/${crate}/${name} COMMAND ${run} WORKING_DIRECTORY "${package_dir}")
            # Like cargo test, which runs each test binary on its own with as many threads as there are cores.
            set_tests_properties(Rust/${crate}/${name} PROPERTIES
                RUN_SERIAL TRUE ENVIRONMENT "CARGO_MANIFEST_DIR=${package_dir}")
            list(APPEND run_commands COMMAND ${run})
        endforeach()
        add_custom_target(${crate}-test ${run_commands}
            WORKING_DIRECTORY "${package_dir}"
            USES_TERMINAL
            VERBATIM
        )
        add_dependencies(${crate}-test ${crate}-test-binaries)
    endforeach()
endfunction()

# The test target of a crate on Windows, where test_rust_crate() runs cargo test as it is.
function(_rust_crate_cargo_test_target)
    cmake_parse_arguments(PARSE_ARGV 0 ARG "" "MANIFEST_PATH;CRATE_NAME" "FEATURE_FLAGS;FEATURES;ENVIRONMENT;DEPENDS")
    _rust_crate_common_setup(
        MANIFEST_PATH "${ARG_MANIFEST_PATH}"
        CRATE_NAME ${ARG_CRATE_NAME}
        TARGET_DIR "${CMAKE_BINARY_DIR}/cargo/tests/${ARG_CRATE_NAME}"
        UNIT_TEST
    )
    list(APPEND cargo_env ${ARG_ENVIRONMENT} "LADYBIRD_SANITIZERS=${RUST_SANITIZERS}")
    # A test binary that links Ladybird's C++ libraries can also hold Rust definitions of their symbols, such as the
    # stubs of LibMedia's test support. The Unix linkers let those take precedence, and MSVC has to be told to allow it.
    if (MSVC)
        list(TRANSFORM cargo_env APPEND " -Clink-arg=/FORCE:MULTIPLE" REGEX "^CARGO_TARGET_.*_RUSTFLAGS=")
    endif()
    # What ladybird_test_links links into the tests, and the libraries of the build that the tests that ask for
    # test-support link, whose import libraries are beside AK's.
    if (OPENSSL_CRYPTO_LIBRARY)
        list(APPEND cargo_env "LADYBIRD_OPENSSL_CRYPTO_LIBRARY=${OPENSSL_CRYPTO_LIBRARY}")
    endif()
    if (TARGET harfbuzz)
        list(APPEND cargo_env "LADYBIRD_HARFBUZZ_LIBRARY=$<TARGET_FILE:harfbuzz>")
    endif()
    if (SQLite3_LIBRARY)
        list(APPEND cargo_env "LADYBIRD_SQLITE_LIBRARY=${SQLite3_LIBRARY}")
    endif()
    if (TARGET yuv)
        list(APPEND cargo_env "LADYBIRD_LIBYUV_LIBRARY=$<TARGET_LINKER_FILE:yuv>")
    endif()
    list(APPEND cargo_env "LADYBIRD_BUILD_DIRECTORY=${CMAKE_BINARY_DIR}"
        "LADYBIRD_LIBRARY_DIRECTORY=$<TARGET_LINKER_FILE_DIR:AK>")
    # cargo test accepts harness arguments after --, not rustc arguments.
    list(FIND cargo_common_flags "--" rustc_flags_start)
    list(SUBLIST cargo_common_flags 0 ${rustc_flags_start} cargo_test_flags)
    list(APPEND cargo_test_flags ${ARG_FEATURE_FLAGS})
    if (ARG_FEATURES)
        list(JOIN ARG_FEATURES "," features)
        list(APPEND cargo_test_flags "--features=${features}")
    endif()
    # Unit tests exercise internal invariants even when using optimized build artifacts.
    list(APPEND cargo_env "CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true")
    # Windows finds the DLLs of the build that test binaries load only on the PATH.
    set(path_modification)
    if (WIN32)
        set(path_modification --modify "PATH=path_list_prepend:${CMAKE_RUNTIME_OUTPUT_DIRECTORY}")
    endif()
    add_custom_target(${ARG_CRATE_NAME}-test
        COMMAND ${CMAKE_COMMAND} -E env ${path_modification} ${cargo_env}
            "${RUST_CARGO}" test --lib ${cargo_test_flags}
        WORKING_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}"
        USES_TERMINAL
        COMMAND_EXPAND_LISTS
    )
    add_dependencies(${ARG_CRATE_NAME}-test AK ${ARG_DEPENDS})
endfunction()

# Shared cargo setup for Rust build and test targets.
function(_rust_crate_common_setup)
    cmake_parse_arguments(PARSE_ARGV 0 ARG "BINARY;UNIT_TEST" "MANIFEST_PATH;CRATE_NAME;TARGET_DIR;LIBRARY_TARGET_DIR;NO_AK" "")

    set(manifest_path "${CMAKE_CURRENT_SOURCE_DIR}/${ARG_MANIFEST_PATH}")

    # Find the workspace Cargo.lock to track as a dependency.
    get_filename_component(workspace_dir "${manifest_path}" DIRECTORY)
    while(NOT EXISTS "${workspace_dir}/Cargo.lock")
        get_filename_component(workspace_dir "${workspace_dir}" DIRECTORY)
    endwhile()

    # Build the uppercased and underscored variants of the target triple.
    string(REPLACE "-" "_" target_underscore "${RUST_TARGET_TRIPLE}")
    string(TOUPPER "${target_underscore}" target_upper)

    # Determine the cargo profile and output directory name.
    string(TOUPPER "${CMAKE_BUILD_TYPE}" build_type_upper)
    if (build_type_upper STREQUAL "DEBUG")
        set(cargo_profile_flag "")
        set(cargo_profile_dir "debug")
    else()
        set(cargo_profile_flag "--release")
        set(cargo_profile_dir "release")
    endif()

    set(cargo_job_pool "")
    if (ARG_TARGET_DIR)
        set(cargo_target_dir "${ARG_TARGET_DIR}")
    elseif (ARG_LIBRARY_TARGET_DIR)
        set(cargo_target_dir "${ARG_LIBRARY_TARGET_DIR}")
    else()
        set(cargo_target_dir "${CMAKE_BINARY_DIR}/cargo/build")
        set(cargo_job_pool JOB_POOL cargo)
    endif()
    set(cargo_output_dir "${cargo_target_dir}/${RUST_TARGET_TRIPLE}/${cargo_profile_dir}")

    # Build environment variables for cargo.
    set(cargo_env
        "CC_${target_underscore}=${CMAKE_C_COMPILER}"
        "CXX_${target_underscore}=${CMAKE_CXX_COMPILER}"
        "CARGO_BUILD_RUSTC=${RUST_RUSTC}"
    )

    if (ARG_BINARY)
        set(rustc_target_flags "${RUSTC_BINARY_TARGET_FLAGS}")
    elseif (ARG_UNIT_TEST)
        set(rustc_target_flags "${RUSTC_TEST_TARGET_FLAGS}")
    else()
        set(rustc_target_flags "${RUSTC_TARGET_FLAGS}")
    endif()

    # rustc itself links the crates of the other target directories.
    if (RUSTC_TARGET_LTO_FLAGS AND NOT ARG_TARGET_DIR)
        string(APPEND rustc_target_flags " ${RUSTC_TARGET_LTO_FLAGS}")
    endif()
    list(APPEND cargo_env "CARGO_TARGET_${target_upper}_RUSTFLAGS=${rustc_target_flags}")

    # Cargo would use these in place of the flags above, which carry the profile, and of the rustc that matches it.
    if (RUSTC_TARGET_PGO_FLAGS)
        list(APPEND cargo_env --unset=RUSTFLAGS --unset=CARGO_ENCODED_RUSTFLAGS --unset=RUSTC)
        list(APPEND cargo_env ${RUSTC_TARGET_PGO_ENVIRONMENT})
    endif()

    # The optimized builds otherwise leave out every debug assertion, which then runs only in unit tests. A sanitizer
    # build is one that is run to find bugs, so it checks them too.
    if (ENABLE_ADDRESS_SANITIZER OR ENABLE_UNDEFINED_SANITIZER)
        list(APPEND cargo_env "CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true")
    endif()

    if (LADYBIRD_GENERATE_SYMBOL_FILES)
        list(APPEND cargo_env "CARGO_PROFILE_RELEASE_DEBUG=line-tables-only")
    endif()

    if (RUSTC_WRAPPER)
        list(APPEND cargo_env
            "RUSTC_WRAPPER=${RUSTC_WRAPPER}"
            "CARGO_INCREMENTAL=0"
        )
    endif()

    if (ARG_NO_AK)
        # A crate linked into AK must not call back into the process heap.
        list(APPEND cargo_env --unset=LADYBIRD_LINKS_AK)
    elseif (NOT ARG_TARGET_DIR)
        # Crates linked against AK use its math functions and process heap.
        list(APPEND cargo_env "LADYBIRD_LINKS_AK=1")
    endif()
    if (Python3_EXECUTABLE)
        list(APPEND cargo_env "LADYBIRD_PYTHON=${Python3_EXECUTABLE}")
    endif()
    # The static fly strings that AK generates, which the ak crate takes in place of generating them itself.
    list(APPEND cargo_env "LADYBIRD_STATIC_FLY_STRINGS=${LADYBIRD_STATIC_FLY_STRINGS}")
    list(APPEND cargo_env "LLVM_LIBC_INCLUDE_DIR=${LLVM_LIBC_INCLUDE_DIR}/llvm-libc")

    # On Windows, rustc invokes the linker directly with MSVC-style flags, so we must not override it with a
    # compiler driver like clang-cl.
    if (NOT WIN32)
        list(APPEND cargo_env
            "CARGO_TARGET_${target_upper}_LINKER=${CMAKE_C_COMPILER}"
            "AR_${target_underscore}=${CMAKE_AR}"
        )
    endif()

    if (APPLE AND CMAKE_OSX_SYSROOT)
        list(APPEND cargo_env "SDKROOT=${CMAKE_OSX_SYSROOT}")
    endif()
    if (APPLE AND CMAKE_OSX_DEPLOYMENT_TARGET)
        list(APPEND cargo_env "MACOSX_DEPLOYMENT_TARGET=${CMAKE_OSX_DEPLOYMENT_TARGET}")
    endif()

    set(cargo_common_flags
        "--target=${RUST_TARGET_TRIPLE}"
        --package ${ARG_CRATE_NAME}
        --manifest-path "${manifest_path}"
        --target-dir "${cargo_target_dir}"
        ${cargo_profile_flag}
        --
        -Cdefault-linker-libraries=yes
        --emit=dep-info
    )

    # Populate the variable names used by the public helpers below.
    set(cargo_common_flags "${cargo_common_flags}" PARENT_SCOPE)
    set(cargo_env "${cargo_env}" PARENT_SCOPE)
    set(cargo_output_dir "${cargo_output_dir}" PARENT_SCOPE)
    set(cargo_job_pool "${cargo_job_pool}" PARENT_SCOPE)
    set(cargo_target_dir "${cargo_target_dir}" PARENT_SCOPE)
    set(manifest_path "${manifest_path}" PARENT_SCOPE)
    set(workspace_dir "${workspace_dir}" PARENT_SCOPE)
endfunction()
