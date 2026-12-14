include_guard(GLOBAL)

include("${CMAKE_CURRENT_LIST_DIR}/vcpkg/base-triplets/lld-version.cmake")

# Detect the Rust toolchain.
find_program(RUST_CARGO cargo REQUIRED)
find_program(RUST_RUSTC rustc REQUIRED)

if (NOT DEFINED RUSTC_WRAPPER)
    set(RUSTC_WRAPPER "$ENV{RUSTC_WRAPPER}" CACHE FILEPATH "Path to a rustc wrapper program, e.g. sccache")
endif()
if (NOT RUSTC_WRAPPER)
    find_program(SCCACHE_PROGRAM sccache)
    if (SCCACHE_PROGRAM)
        set(RUSTC_WRAPPER "${SCCACHE_PROGRAM}" CACHE FILEPATH "Path to a rustc wrapper program, e.g. sccache" FORCE)
    endif()
endif()

if (NOT DEFINED CACHE{RUST_TARGET_TRIPLE})
    execute_process(COMMAND "${RUST_RUSTC}" -vV OUTPUT_VARIABLE rustc_verbose)
    string(REGEX MATCH "host: ([^\n]+)" _ "${rustc_verbose}")
    string(STRIP "${CMAKE_MATCH_1}" host_triple)
    set(RUST_TARGET_TRIPLE "${host_triple}" CACHE INTERNAL "Rust target triple")
endif()

function(rust_llvm_major_version result_var)
    execute_process(
        COMMAND "${RUST_RUSTC}" -vV
        OUTPUT_VARIABLE rustc_verbose
        WORKING_DIRECTORY "${CMAKE_BINARY_DIR}"
    )
    if (rustc_verbose MATCHES "LLVM version: ([0-9]+)")
        set(${result_var} "${CMAKE_MATCH_1}" PARENT_SCOPE)
    else()
        set(${result_var} "" PARENT_SCOPE)
    endif()
endfunction()

function(rust_check_linker_plugin_lto result_var reason_var)
    set(${result_var} FALSE PARENT_SCOPE)

    rust_llvm_major_version(rustc_llvm_version)
    if (NOT rustc_llvm_version)
        set(${reason_var} "rustc does not name its LLVM version" PARENT_SCOPE)
        return()
    endif()

    # CMake identifies the linker once for a build directory, so this asks the compiler about the one selected now.
    set(linker_option "")
    if (LAGOM_USE_LINKER)
        set(linker_option "-fuse-ld=${LAGOM_USE_LINKER}")
    endif()
    ladybird_lld_version("${CMAKE_CXX_COMPILER}" "${linker_option}" lld_version)
    if (NOT lld_version)
        set(${reason_var} "the linker is not LLD" PARENT_SCOPE)
        return()
    endif()
    if (lld_version VERSION_LESS rustc_llvm_version)
        set(${reason_var}
            "LLD ${lld_version} is older than LLVM ${rustc_llvm_version}, which rustc is built on"
            PARENT_SCOPE)
        return()
    endif()

    set(${result_var} TRUE PARENT_SCOPE)
endfunction()
