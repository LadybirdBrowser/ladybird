set(VCPKG_BUILD_TYPE release)
set(VCPKG_LIBRARY_LINKAGE static)

block(SCOPE_FOR VARIABLES PROPAGATE VCPKG_LIBRARY_LINKAGE VCPKG_HASH_ADDITIONAL_FILES)
    set(dynamic_library_files
        "${CMAKE_CURRENT_LIST_DIR}/../../lgpl-libraries.txt"
        "${CMAKE_CURRENT_LIST_DIR}/../../dynamic-libraries.txt"
    )
    set(dynamic_ports "")
    foreach (dynamic_library_file IN LISTS dynamic_library_files)
        file(STRINGS "${dynamic_library_file}" libraries REGEX "^[^#]")
        list(APPEND dynamic_ports ${libraries})
    endforeach()
    if (PORT IN_LIST dynamic_ports)
        set(VCPKG_LIBRARY_LINKAGE dynamic)
        # vcpkg hashes only the triplet file itself, so a cached static build would otherwise be reused.
        list(APPEND VCPKG_HASH_ADDITIONAL_FILES ${dynamic_library_files})
    endif()
endblock()

# A link-time optimized build compiles static libraries to bitcode, so that linking them optimizes them too.
if (LADYBIRD_VCPKG_LTO)
    set(c_compiler "$ENV{CC}")
    if (c_compiler STREQUAL "")
        set(c_compiler cc)
    endif()
    set(cxx_compiler "$ENV{CXX}")
    if (cxx_compiler STREQUAL "")
        set(cxx_compiler c++)
    endif()

    # vcpkg evaluates this file for every port in one process.
    foreach (language IN ITEMS c cxx)
        set(compiler "${${language}_compiler}")
        get_property(compiler_version GLOBAL PROPERTY "LADYBIRD_COMPILER_VERSION:${compiler}")
        if (NOT compiler_version)
            execute_process(COMMAND "${compiler}" --version OUTPUT_VARIABLE compiler_version ERROR_QUIET)
            set_property(GLOBAL PROPERTY "LADYBIRD_COMPILER_VERSION:${compiler}" "${compiler_version}")
        endif()
        set(${language}_clang_version "")
        if (NOT compiler_version MATCHES "^Apple clang" AND compiler_version MATCHES "clang version ([0-9]+(\\.[0-9]+)*)")
            set(${language}_clang_version "${CMAKE_MATCH_1}")
        endif()
    endforeach()

    # Both languages compile to bitcode, so the C and C++ compilers have to be the same Clang.
    set(lld_version "")
    if (c_clang_version AND c_clang_version STREQUAL cxx_clang_version)
        string(REGEX MATCH "^[0-9]+" clang_version "${c_clang_version}")
        set(lld_version_file "${CMAKE_CURRENT_LIST_DIR}/../base-triplets/lld-version.cmake")
        include("${lld_version_file}")
        ladybird_lld_version("${c_compiler}" -fuse-ld=lld lld_version)
    endif()

    # An LLD that is older than Clang rejects its bitcode.
    if (lld_version AND lld_version VERSION_GREATER_EQUAL clang_version)
        set(vendorless_target_file "${CMAKE_CURRENT_LIST_DIR}/../base-triplets/vendorless-clang-target.cmake")

        # Shared libraries link the static ones too, and other linkers than LLD need a plugin for bitcode.
        string(APPEND VCPKG_LINKER_FLAGS " -fuse-ld=lld")

        if (VCPKG_LIBRARY_LINKAGE STREQUAL "static")
            include("${vendorless_target_file}")
            ladybird_vendorless_clang_target_option("${c_compiler}" vendorless_target_option)
            string(APPEND VCPKG_C_FLAGS " -flto=thin ${vendorless_target_option}")
            string(APPEND VCPKG_CXX_FLAGS " -flto=thin ${vendorless_target_option}")
        endif()

        # vcpkg hashes only the triplet file itself, so a cached build without the flags would otherwise be reused.
        list(APPEND VCPKG_HASH_ADDITIONAL_FILES
            "${CMAKE_CURRENT_LIST_FILE}"
            "${vendorless_target_file}"
            "${lld_version_file}"
        )
    endif()
endif()

if (VCPKG_CMAKE_SYSTEM_NAME STREQUAL "Linux" AND PORT STREQUAL "qtbase")
    # vcpkg disables the AT-SPI bridge. Enable it for the Linux Qt runtime using the system AT-SPI headers.
    list(APPEND VCPKG_CMAKE_CONFIGURE_OPTIONS
        -DCMAKE_DISABLE_FIND_PACKAGE_ATSPI2=OFF
        -DFEATURE_accessibility_atspi_bridge=ON
    )
endif()
