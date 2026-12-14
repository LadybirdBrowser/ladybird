set_property(GLOBAL PROPERTY JOB_POOLS "${JOB_POOLS};cargo=1")

include(rust_toolchain)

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
# the one build graph, rather than by running cargo. See Meta/CargoReplay/record.py.
option(LADYBIRD_CARGO_REPLAY "Build Rust crates from a recording of cargo's builds rather than with cargo" OFF)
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
    set(ffi_output "")
    set(sync_ffi_header_commands "")
    foreach(ffi_header IN LISTS ARG_FFI_HEADERS)
        list(APPEND ffi_output "${ARG_FFI_OUTPUT_DIR}/${ffi_header}")
        list(APPEND sync_ffi_header_commands
            COMMAND
                ${CMAKE_COMMAND}
                    -DCARGO_BUILD_SCRIPT_DIR=${cargo_output_dir}/build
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
        DEPENDS "${ARG_CARGO_OUTPUT}"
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

# test_rust_crate(MANIFEST_PATH path/to/Cargo.toml CRATE_NAME name [LINKS_AK] [ENVIRONMENT VARIABLE=value...])
#
# Adds the target <crate>-test, which runs the unit tests of the crate.
# LINKS_AK is for a crate whose tests call functions of the ak crate that C++ implements. Builds in which tests cannot
# link the C++ libraries do not have the target.
function(test_rust_crate)
    cmake_parse_arguments(PARSE_ARGV 0 ARG "LINKS_AK" "MANIFEST_PATH;CRATE_NAME" "ENVIRONMENT")
    if (ARG_LINKS_AK)
        if (NOT RUST_TESTS_CAN_LINK_CXX_LIBRARIES)
            return()
        endif()
        list(APPEND ARG_ENVIRONMENT "LADYBIRD_LIBRARY_DIRECTORY=$<TARGET_LINKER_FILE_DIR:AK>")
    endif()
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
    # Test binaries link OpenSSL themselves where libcrypto_rust is asked to; see its build script.
    if (OPENSSL_CRYPTO_LIBRARY)
        list(APPEND cargo_env "LADYBIRD_OPENSSL_CRYPTO_LIBRARY=${OPENSSL_CRYPTO_LIBRARY}")
    endif()
    # And HarfBuzz where libgfx_rust is asked to; see its build script.
    if (TARGET harfbuzz)
        list(APPEND cargo_env "LADYBIRD_HARFBUZZ_LIBRARY=$<TARGET_FILE:harfbuzz>")
    endif()
    # cargo test accepts harness arguments after --, not rustc arguments.
    list(FIND cargo_common_flags "--" rustc_flags_start)
    list(SUBLIST cargo_common_flags 0 ${rustc_flags_start} cargo_test_flags)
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
    add_dependencies(${ARG_CRATE_NAME}-test AK)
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
    set(manifest_path "${manifest_path}" PARENT_SCOPE)
    set(workspace_dir "${workspace_dir}" PARENT_SCOPE)
endfunction()
