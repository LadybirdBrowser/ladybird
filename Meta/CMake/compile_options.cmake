# Flags shared by Lagom and Ladybird.
set(CMAKE_CXX_STANDARD 23)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

set(CMAKE_CXX_SCAN_FOR_MODULES OFF)

set(CMAKE_COLOR_DIAGNOSTICS ON)

macro(add_cxx_compile_options)
    set(args "")
    foreach(arg ${ARGN})
        string(APPEND args ${arg}$<SEMICOLON>)
    endforeach()
    add_compile_options($<$<COMPILE_LANGUAGE:C,CXX,ASM>:${args}>)
endmacro()

# For options that only mean something to C++, some of which GCC rejects when it compiles C.
macro(add_cxx_only_compile_options)
    set(args "")
    foreach(arg ${ARGN})
        string(APPEND args ${arg}$<SEMICOLON>)
    endforeach()
    add_compile_options($<$<COMPILE_LANGUAGE:CXX>:${args}>)
endmacro()

macro(add_cxx_compile_definitions)
    set(args "")
    foreach(arg ${ARGN})
        string(APPEND args ${arg}$<SEMICOLON>)
    endforeach()
    add_compile_definitions($<$<COMPILE_LANGUAGE:C,CXX,ASM>:${args}>)
endmacro()

macro(add_cxx_link_options)
    set(args "")
    foreach(arg ${ARGN})
        string(APPEND args ${arg}$<SEMICOLON>)
    endforeach()
    add_link_options($<$<LINK_LANGUAGE:C,CXX>:${args}>)
endmacro()

include(CheckLinkerFlag)
include(CMakePushCheckState)
function(add_cxx_link_option_if_supported option)
    cmake_push_check_state()
    if (MSVC)
        set(CMAKE_REQUIRED_LINK_OPTIONS /WX)
    else()
        set(CMAKE_REQUIRED_LINK_OPTIONS -Werror)
    endif()
    check_linker_flag(CXX ${option} LAGOM_LINKER_SUPPORTS_${option})
    if (${LAGOM_LINKER_SUPPORTS_${option}})
        add_cxx_link_options(${option})
    endif()
    cmake_pop_check_state()
endfunction()

# RUSTC_TARGET_CPU_FLAGS names the same CPU for rustc, so that Rust code runs on the instruction set C++ code does.
if (LADYBIRD_BASELINE_CPU_TARGET)
    # Binaries that run on other machines, and ccache caches that different runners share, need a common architecture.
    if (APPLE AND CMAKE_SYSTEM_PROCESSOR STREQUAL "arm64")
        add_cxx_compile_options(-mcpu=apple-m1)
        set(RUSTC_TARGET_CPU_FLAGS -Ctarget-cpu=apple-m1)
    elseif (CMAKE_SYSTEM_PROCESSOR MATCHES "^(aarch64|arm64)$")
        # Keep distributed binaries usable on ARMv8.0 CPUs such as the Cortex-A53 and Cortex-A72. Atomic operations call
        # small helpers that use the large system extensions (LSE) when the CPU has them, as rustc's target does too.
        if (LADYBIRD_PGO_GENERATE)
            # Every profile counter is updated atomically, so an instrumented build requires LSE instead.
            add_cxx_compile_options(-march=armv8-a+lse)
            set(RUSTC_TARGET_CPU_FLAGS -Ctarget-cpu=generic -Ctarget-feature=+lse)
        else()
            add_cxx_compile_options(-march=armv8-a -moutline-atomics)
            set(RUSTC_TARGET_CPU_FLAGS -Ctarget-cpu=generic)
        endif()
    elseif (CMAKE_SYSTEM_PROCESSOR MATCHES "^(x86_64|amd64|AMD64)$")
        # Keep distributed binaries usable on SSE4.2/POPCNT machines without AVX or BMI.
        add_cxx_compile_options(-march=x86-64-v2)
        set(RUSTC_TARGET_CPU_FLAGS -Ctarget-cpu=x86-64-v2)
    endif()
elseif (CMAKE_SYSTEM_PROCESSOR STREQUAL "riscv64")
    # On RISC-V the generic -march=native is not yet supported and both gcc and clang require an explicit
    # ISA or target string. Unfortunately hardware probing is also neither easy nor reliable at the moment.
    # For the time being use the defaults for the best compatibility with existing hardware and toolchains.
    # FIXME: Remove this branch once -march=native is supported.
elseif (NOT CMAKE_CROSSCOMPILING)
    # In all other cases, compile for the native architecture of the host system.
    add_cxx_compile_options(-march=native)
    set(RUSTC_TARGET_CPU_FLAGS -Ctarget-cpu=native)
endif()

# Stack walks such as the crash handler's follow frame pointers. Apple platforms keep them by default, and Windows
# unwinds through the unwind tables its ABI requires instead, so only other platforms need to ask for them.
if (NOT APPLE AND NOT WIN32)
    add_cxx_compile_options(-fno-omit-frame-pointer)
    set(RUSTC_TARGET_FRAME_POINTER_FLAGS -Cforce-frame-pointers=yes)
endif()

add_cxx_compile_options(-Wcast-qual)
add_cxx_compile_options(-Wformat=2)
add_cxx_compile_options(-Wimplicit-fallthrough)
add_cxx_compile_options(-Wlogical-op)
add_cxx_compile_options(-Wmissing-declarations)
add_cxx_compile_options(-Wmissing-field-initializers)
if (CMAKE_CXX_COMPILER_ID STREQUAL "AppleClang")
    # Apple Clang does not include this diagnostic in -Wmissing-field-initializers as upstream Clang does.
    add_cxx_compile_options(-Wmissing-designated-field-initializers)
endif()
add_cxx_only_compile_options(-Wsuggest-override)

add_cxx_only_compile_options(-Wno-invalid-offsetof)
add_cxx_compile_options(-Wno-maybe-uninitialized)
add_cxx_compile_options(-Wno-shorten-64-to-32)
add_cxx_compile_options(-Wno-unknown-warning-option)
add_cxx_compile_options(-Wno-unused-command-line-argument)
add_cxx_only_compile_options(-Wno-user-defined-literals)

add_cxx_compile_options(-Werror)

if (CMAKE_CXX_COMPILER_ID MATCHES "Clang")
    add_cxx_compile_options(-Wpadded-bitfield)
endif()

if (NOT MSVC)
    add_cxx_compile_options(-Wall -Wextra)
    add_cxx_compile_options(-fno-exceptions)
    add_cxx_compile_options(-ffp-contract=off)
    add_cxx_compile_options(-fstrict-flex-arrays=2)
    add_cxx_compile_options(-fstack-protector-strong)
    add_cxx_compile_options(-fsigned-char)
    add_cxx_compile_options(-ftrivial-auto-var-init=zero)
    add_cxx_compile_options(-ggnu-pubnames)
    add_cxx_link_options(-fstack-protector-strong)
    if (UNIX AND NOT APPLE AND NOT ENABLE_FUZZERS)
        add_cxx_compile_options(-fno-semantic-interposition)
        add_cxx_only_compile_options(-fvisibility-inlines-hidden)
    endif()
endif()

if (CMAKE_CXX_COMPILER_ID MATCHES "Clang")
    add_cxx_compile_options(-Wno-implicit-const-int-float-conversion)
    add_cxx_only_compile_options(-Wno-unqualified-std-cast-call)

    # Used for the #embed directive.
    # FIXME: Remove this once #embed is no longer an extension.
    add_cxx_compile_options(-Wno-c23-extensions)
endif()

if (CMAKE_CXX_COMPILER_ID MATCHES "Clang" AND NOT MSVC)
    # Clang's default constexpr-steps limit is 1048576(2^20), GCC doesn't have one
    add_cxx_only_compile_options(-fconstexpr-steps=16777216)

    add_cxx_compile_options(-Wmissing-prototypes)
elseif (CMAKE_CXX_COMPILER_ID STREQUAL "GNU")
    add_cxx_only_compile_options(-Wno-literal-suffix)
    add_cxx_compile_options(-Wvla)

    # FIXME: These warnings trigger on Function and ByteBuffer in GCC (only when LTO is disabled...)
    #        investigate this and maybe reenable them if they're not false positives/invalid.
    add_cxx_compile_options(-Wno-array-bounds)
    add_cxx_compile_options(-Wno-stringop-overflow)

    # FIXME: This warning seems useful but has too many false positives with GCC 13.
    add_cxx_only_compile_options(-Wno-dangling-reference)
elseif (MSVC)
    # Warning options and defines
    add_cxx_compile_options(/W4)
    add_cxx_compile_options(-Wno-reserved-identifier)
    add_cxx_compile_options(-Wno-microsoft-unqualified-friend) # MSVC doesn't support unqualified friends
    add_cxx_compile_definitions(_CRT_SECURE_NO_WARNINGS) # _s replacements not desired (or implemented on any other platform other than VxWorks)
    add_cxx_compile_definitions(_CRT_NONSTDC_NO_WARNINGS) # POSIX names are just fine, thanks

    # Windows API defines
    add_cxx_compile_definitions(_USE_MATH_DEFINES)
    add_cxx_compile_definitions(NOMINMAX)
    add_cxx_compile_definitions(WIN32_LEAN_AND_MEAN)
    add_cxx_compile_definitions(_WIN32_WINNT=0x0A00)
    add_cxx_compile_definitions(WINVER=0x0A00)

    # TODO: Use export macros everywhere
    set(CMAKE_WINDOWS_EXPORT_ALL_SYMBOLS ON)

    # full symbolic debugginng information
    add_cxx_compile_options(/Z7)

    # Compiler options
    # disable exceptions
    add_cxx_compile_options(/EHs-)
    # disable floating-point expression contraction, which the default /fp:precise allows
    add_cxx_compile_options(/clang:-ffp-contract=off)
    # reduces object size
    add_cxx_compile_options(/Zc:inline)
    # equivalent of -fvisibility-inlines-hidden
    add_cxx_compile_options(/Zc:dllexportInlines-)
    add_cxx_compile_options(/clang:-fstrict-flex-arrays=2)
    add_cxx_compile_options(/clang:-ftrivial-auto-var-init=zero)
    # create COMDATs from functions and data, enables deduplication
    add_cxx_compile_options(/Gw)
    add_cxx_compile_options(/Gy)
    # enable control flow protection
    add_cxx_compile_options(/guard:cf)

    # Linker options
    # increase stack size reserve to match Linux
    add_cxx_link_options(/STACK:0x800000)
    # enable control flow protection
    add_cxx_link_options(/GUARD:CF)
    add_cxx_link_option_if_supported(-prefetch-inputs)

    # Use ghash compressed debug info for build time and pdb size reduction
    if (CMAKE_BUILD_TYPE STREQUAL "RelWithDebInfo" OR CMAKE_BUILD_TYPE STREQUAL "Debug")
        add_cxx_compile_options(-gcodeview-ghash)
        add_cxx_link_options(/DEBUG:GHASH)
    endif()
endif()

include(${CMAKE_CURRENT_LIST_DIR}/sanitizers.cmake)

include(CheckPIESupported)
check_pie_supported(LANGUAGES CXX)
if(CMAKE_CXX_LINK_PIE_SUPPORTED)
    set(CMAKE_POSITION_INDEPENDENT_CODE ON)
endif()

include(CheckCXXSourceCompiles)
if (LINUX)
    # Some distributions' compilers define _FORTIFY_SOURCE themselves, and a different value than ours is an error.
    add_cxx_compile_options(-U_FORTIFY_SOURCE -D_FORTIFY_SOURCE=3)
    add_cxx_compile_definitions(_FILE_OFFSET_BITS=64)
    add_cxx_compile_options(-fstack-clash-protection)
    add_cxx_link_option_if_supported(LINKER:-z,relro)
    add_cxx_link_option_if_supported(LINKER:-z,now)

    # glibc older than 2.36 cannot load binaries with packed relative relocations, but linkers can still produce them.
    # The checks are nested because __GLIBC_PREREQ(2, 36) does not parse in an #if where the macro is not defined.
    check_cxx_source_compiles("
        #include <features.h>
        #ifdef __GLIBC__
        #    if !__GLIBC_PREREQ(2, 36)
        #        error glibc is too old to load packed relative relocations
        #    endif
        #endif
        int main() { }
    " LAGOM_LIBC_SUPPORTS_PACKED_RELATIVE_RELOCS)
    if (LAGOM_LIBC_SUPPORTS_PACKED_RELATIVE_RELOCS)
        add_cxx_link_option_if_supported(LINKER:-z,pack-relative-relocs)
    endif()
endif()

if (APPLE)
    list(APPEND CMAKE_PREFIX_PATH /opt/homebrew)
    add_cxx_link_options(LINKER:-dead_strip)

    # The debug info of LTO code lives in the objects the linker generates, which it deletes after linking unless told
    # where to keep them; dsymutil reads it from there.
    if (LADYBIRD_GENERATE_SYMBOL_FILES)
        file(MAKE_DIRECTORY "${CMAKE_BINARY_DIR}/lto")
        add_cxx_link_options("LINKER:-object_path_lto,${CMAKE_BINARY_DIR}/lto/$<TARGET_PROPERTY:NAME>")
    endif()
endif()

if (HAIKU)
    # Haiku needs some extra compile definitions to make important stuff in its headers available.
    add_compile_definitions(_DEFAULT_SOURCE)
    add_compile_definitions(_GNU_SOURCE)
    add_compile_definitions(__USE_GNU)
endif()

if (NOT WIN32)
    add_cxx_link_option_if_supported(LINKER:--gdb-index)
    add_cxx_link_option_if_supported(LINKER:--build-id)
    add_cxx_link_option_if_supported(LINKER:--gc-sections)

    if (NOT ENABLE_FUZZERS)
        add_cxx_link_option_if_supported(LINKER:-Bsymbolic-non-weak-functions)
    endif()

    # A folded function appears under another function's name in stack traces.
    if (CMAKE_BUILD_TYPE STREQUAL "Release" AND NOT ENABLE_FUZZERS AND NOT ENABLE_FUZZERS_LIBFUZZER
        AND NOT ENABLE_FUZZERS_OSSFUZZ AND NOT ENABLE_ADDRESS_SANITIZER AND NOT ENABLE_MEMORY_SANITIZER
        AND NOT ENABLE_THREAD_SANITIZER AND NOT ENABLE_UNDEFINED_SANITIZER AND NOT LADYBIRD_PGO_GENERATE)
        add_cxx_link_option_if_supported(LINKER:--icf=safe)
    endif()
endif()

if (NOT WIN32 AND NOT APPLE AND NOT ENABLE_FUZZERS)
    # NOTE: Assume ELF
    # NOTE: --no-undefined is not compatible with clang sanitizer runtimes
    # NOTE: Some BSDs don't export all symbols from LibC so we can't use --no-undefined
    if ((CMAKE_CXX_COMPILER_ID MATCHES "Clang$" AND (ENABLE_ADDRESS_SANITIZER OR ENABLE_MEMORY_SANITIZER OR ENABLE_THREAD_SANITIZER OR ENABLE_UNDEFINED_SANITIZER OR ENABLE_LAGOM_COVERAGE_COLLECTION)) OR BSD)
        add_link_options(LINKER:--allow-shlib-undefined)
        add_link_options(LINKER:-z,undefs)
    else()
        add_link_options(LINKER:-z,defs)
        add_link_options(LINKER:--no-undefined)
        add_link_options(LINKER:--no-allow-shlib-undefined)
    endif()
endif()

if (CMAKE_BUILD_TYPE STREQUAL "Debug")
    if (NOT MSVC)
        add_cxx_compile_options(-ggdb3)
        add_cxx_compile_options(-Og)
    endif()
elseif (CMAKE_BUILD_TYPE STREQUAL "RelWithDebInfo")
    if (NOT MSVC)
        add_cxx_compile_options(-O2)
        add_cxx_compile_options(-g1)
    else()
        # Add OPT:REF either way as it doesn't impact debugging experience negatively and decreases binary size
        # see: https://learn.microsoft.com/en-us/cpp/build/reference/opt-optimizations?view=msvc-170
        # This doesn't play nicely with ASAN
        if (NOT ENABLE_ADDRESS_SANITIZER)
            add_cxx_link_options(/OPT:REF)
        endif()
        # Override /Ob1 that cmake adds to allow inlining on all functions.
        # This makes debugging worse but is closer to a normal build for profiling and testing.
        add_cxx_compile_options(/O2)
    endif()
elseif (CMAKE_BUILD_TYPE STREQUAL "Release")
    if (NOT MSVC)
        add_cxx_compile_options(-O3)

        # Line tables, inlined frames included, are what symbolicating a crash report needs.
        if (LADYBIRD_GENERATE_SYMBOL_FILES)
            add_cxx_compile_options(-g1)
        endif()
    else()
        add_cxx_compile_options(/O2)
    endif()
endif()

if (MSVC AND LADYBIRD_GENERATE_SYMBOL_FILES)
    add_cxx_link_options(/DEBUG /PDBALTPATH:%_PDB%)
    if (NOT ENABLE_ADDRESS_SANITIZER)
        add_cxx_link_options(/OPT:REF,ICF)
    endif()
endif()

if (LADYBIRD_ENABLE_LTO)
    include(CheckIPOSupported)
    check_ipo_supported(RESULT IPO_AVAILABLE OUTPUT output)
    if(IPO_AVAILABLE)
        set(CMAKE_INTERPROCEDURAL_OPTIMIZATION TRUE)
    else()
        message(WARNING "Not enabling IPO as it is not supported: ${output}")
    endif()

    set(rust_linker_plugin_lto FALSE)
    if (IPO_AVAILABLE AND CMAKE_CXX_COMPILER_ID STREQUAL "Clang" AND NOT MSVC)
        include("${CMAKE_CURRENT_LIST_DIR}/vcpkg/base-triplets/vendorless-clang-target.cmake")
        ladybird_vendorless_clang_target_option("${CMAKE_CXX_COMPILER}" vendorless_target_option)
        if (vendorless_target_option AND NOT CMAKE_CXX_COMPILER_TARGET AND NOT CMAKE_CROSSCOMPILING)
            add_cxx_compile_options(${vendorless_target_option})
            add_cxx_link_options(${vendorless_target_option})
        endif()

        # The linker of Apple rejects the bitcode of rustc, so this leaves out its Clang.
        if (NOT CMAKE_CROSSCOMPILING)
            include(rust_toolchain)
            rust_check_linker_plugin_lto(rust_linker_plugin_lto reason)
            if (NOT rust_linker_plugin_lto)
                message(WARNING "Not optimizing Rust code at link time: ${reason}")
            endif()

            # The answer changes with the Rust toolchain.
            set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${CMAKE_SOURCE_DIR}/rust-toolchain.toml")
        endif()
        if (rust_linker_plugin_lto)
            set(RUSTC_TARGET_LTO_FLAGS -Clinker-plugin-lto)

            # DWARF 5 lists the name of a compile unit among its source files, and flatpak-builder fails on the names
            # that rustc gives its compile units. rustc writes DWARF 4, which the linker only keeps to if Clang does.
            add_cxx_compile_options(-fdebug-default-version=4)
        endif()
    endif()
    message(STATUS "Link-time optimization of Rust code with the C++ code: ${rust_linker_plugin_lto}")
endif()

if (LADYBIRD_PGO_GENERATE OR LADYBIRD_PGO_PROFILE)
    if (NOT CMAKE_CXX_COMPILER_ID MATCHES "^(Apple)?Clang$")
        message(FATAL_ERROR "Profile-guided optimization needs Clang")
    endif()
    if (LADYBIRD_PGO_GENERATE AND LADYBIRD_PGO_PROFILE)
        message(FATAL_ERROR "LADYBIRD_PGO_GENERATE and LADYBIRD_PGO_PROFILE cannot be set together")
    endif()
    if (ENABLE_LAGOM_COVERAGE_COLLECTION)
        message(FATAL_ERROR "Profile-guided optimization cannot be combined with ENABLE_LAGOM_COVERAGE_COLLECTION")
    endif()
    if (LADYBIRD_PGO_PROFILE MATCHES "[ \t]" OR CMAKE_BINARY_DIR MATCHES "[ \t]")
        message(FATAL_ERROR "Profile-guided optimization needs paths without whitespace, which separates the flags of "
            "rustc")
    endif()
    if (DEFINED ENV{RUSTFLAGS} OR DEFINED ENV{CARGO_ENCODED_RUSTFLAGS})
        message(FATAL_ERROR "Profile-guided optimization needs the Rust flags of the build, which Cargo ignores when "
            "RUSTFLAGS or CARGO_ENCODED_RUSTFLAGS is set")
    endif()
    set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${CMAKE_SOURCE_DIR}/rust-toolchain.toml")
    include(rust_toolchain)
    rust_llvm_major_version(rust_llvm_version)
    string(REGEX MATCH "^[0-9]+" clang_major_version "${CMAKE_CXX_COMPILER_VERSION}")
    # Apple Clang numbers its versions apart from LLVM.
    if (NOT CMAKE_CXX_COMPILER_ID STREQUAL "AppleClang" AND NOT rust_llvm_version STREQUAL clang_major_version)
        message(FATAL_ERROR "Profile-guided optimization needs rustc to be built on the LLVM of Clang "
            "${clang_major_version}, which writes and reads the same profiles, but rustc is built on LLVM "
            "${rust_llvm_version}")
    endif()
    # rustc names Rust functions after its own release, so a profile only matches Rust code that the same release
    # compiles.
    file(READ "${CMAKE_SOURCE_DIR}/rust-toolchain.toml" rust_toolchain)
    if (rust_toolchain MATCHES "channel = \"([0-9]+\\.[0-9]+\\.[0-9]+)\"")
        set(pinned_rust_version "${CMAKE_MATCH_1}")
        execute_process(
            COMMAND "${RUST_RUSTC}" --version
            OUTPUT_VARIABLE rustc_version
            OUTPUT_STRIP_TRAILING_WHITESPACE
            WORKING_DIRECTORY "${CMAKE_BINARY_DIR}"
        )
        string(REGEX REPLACE "^rustc ([^ ]+).*" "\\1" rustc_version "${rustc_version}")
        if (NOT rustc_version STREQUAL pinned_rust_version)
            message(FATAL_ERROR "Profile-guided optimization needs rustc ${pinned_rust_version}, which "
                "rust-toolchain.toml pins, but ${RUST_RUSTC} is rustc ${rustc_version}")
        endif()
    endif()
endif()
if (LADYBIRD_PGO_GENERATE)
    if (BUILD_SHARED_LIBS)
        message(FATAL_ERROR "LADYBIRD_PGO_GENERATE needs a static build, so that one profile runtime writes all the "
            "counters of a process")
    endif()
    add_compile_definitions(LADYBIRD_PGO_GENERATE)
    # Threads that run the same code at once lose counts without atomic updates.
    # cc-rs passes the Rust flag on to the C code that crates compile, and refuses it without a directory.
    if (MSVC)
        # clang-cl names the profile runtime in each object, for the linker to find next to the compiler.
        add_cxx_compile_options(-fprofile-generate=${CMAKE_BINARY_DIR}/profiles /clang:-fprofile-update=atomic)
        # lld-link folds identical code wherever it drops unreferenced code, unless it is told not to.
        add_cxx_link_options(/OPT:NOICF)
    else()
        add_cxx_compile_options(-fprofile-generate=${CMAKE_BINARY_DIR}/profiles -fprofile-update=atomic)
        add_cxx_link_options(-fprofile-generate=${CMAKE_BINARY_DIR}/profiles)
    endif()
    set(RUSTC_TARGET_PGO_FLAGS -Cprofile-generate=${CMAKE_BINARY_DIR}/profiles
        -Cllvm-args=-instrprof-atomic-counter-update-all --cfg ladybird_pgo_generate)
    if (MSVC)
        # rustc gives each function a section of its own, which lld-link drops for the second copy of a function that
        # two crate archives define, while the profile data of that copy still refers to it. Only an unstable flag
        # turns these sections off.
        list(APPEND RUSTC_TARGET_PGO_FLAGS -Zfunction-sections=no)
        set(RUSTC_TARGET_PGO_ENVIRONMENT RUSTC_BOOTSTRAP=1)
    endif()
elseif (LADYBIRD_PGO_PROFILE)
    # Clang and rustc take forward slashes on Windows too, which need no escaping on the way to them.
    cmake_path(SET pgo_profile "${LADYBIRD_PGO_PROFILE}")
    add_cxx_compile_options(-fprofile-use=${pgo_profile} -Wno-profile-instr-unprofiled
        -Wno-profile-instr-out-of-date -Wno-backend-plugin)
    if (NOT MSVC)
        add_cxx_link_options(-fprofile-use=${pgo_profile})
    endif()
    set(RUSTC_TARGET_PGO_FLAGS -Cprofile-use=${pgo_profile})
endif()

if (ENABLE_LAGOM_COVERAGE_COLLECTION)
    if (CMAKE_CXX_COMPILER_ID MATCHES "Clang$" AND NOT ENABLE_FUZZERS)
        add_cxx_compile_options(-fprofile-instr-generate -fcoverage-mapping)
        add_cxx_link_options(-fprofile-instr-generate)
    else()
        message(FATAL_ERROR
            "Collecting code coverage is unsupported in this configuration.")
    endif()
endif()
