# NB: This is vcpkg's own mimalloc 2.2.7 port with the padding after each block turned off in release builds. The secure
#     build pads every block to check for overflows when it is freed, which pushes many allocations into the next size
#     class. Debug builds keep the check.
#     medium-pages.diff lets a medium page hold as few as 2 blocks instead of 8. Bigger blocks get pages of their own.
#     reseed-heaps.diff adds mi_thread_reseed_heaps(), for a process that was made with fork(): it gives the heaps of
#     the calling thread new random state, so that the process does not give its new pages the keys of its siblings.
vcpkg_from_github(
    OUT_SOURCE_PATH SOURCE_PATH
    REPO microsoft/mimalloc
    REF "v${VERSION}"
    SHA512 19f5481c98822c6a279e2f2d26d6c54918e18bcafd515a76ca3a3845f3a5e599236ea042f9cadaf793dce0c1ede347d76cc2fc5503094288362a78034d4d8f71
    HEAD_REF master
    PATCHES
        pkgconfig-cxx.diff
        medium-pages.diff
        reseed-heaps.diff
)

vcpkg_check_features(OUT_FEATURE_OPTIONS FEATURE_OPTIONS
    FEATURES
        override    MI_OVERRIDE
        secure      MI_SECURE
)
# mimalloc compiles itself for ARMv8.1 on arm64 unless MI_NO_OPT_ARCH is set, so on Linux it would be the one library
# that ARMv8.0 CPUs such as the Cortex-A53 and Cortex-A72 cannot run. Without it, mimalloc gets the compiler's default
# target like every other port, and its atomic operations call small helpers that use the large system extensions (LSE)
# when the CPU has them.
if(VCPKG_TARGET_IS_LINUX)
    list(APPEND FEATURE_OPTIONS -DMI_NO_OPT_ARCH=ON)
endif()
# One live block keeps its whole page, so use smaller pages than the default 64 KiB for small blocks and 512 KiB for
# medium blocks. The secure build needs small pages to be at least as big as OS pages.
if(VCPKG_TARGET_IS_LINUX AND VCPKG_TARGET_ARCHITECTURE STREQUAL "arm64")
    # OS pages can be 64 KiB, so only medium pages are smaller, at 128 KiB.
    set(PAGE_SIZES "MI_MEDIUM_PAGE_SHIFT=17")
else()
    # 16 KiB small pages and 64 KiB medium pages.
    set(PAGE_SIZES "MI_SEGMENT_SLICE_SHIFT=14;MI_MEDIUM_PAGE_SHIFT=16")
endif()

string(COMPARE EQUAL "${VCPKG_LIBRARY_LINKAGE}" "static" MI_BUILD_STATIC)
string(COMPARE EQUAL "${VCPKG_LIBRARY_LINKAGE}" "dynamic" MI_BUILD_SHARED)

vcpkg_cmake_configure(
    SOURCE_PATH "${SOURCE_PATH}"
    OPTIONS
        ${FEATURE_OPTIONS}
        "-DMI_EXTRA_CPPDEFS=${PAGE_SIZES}"
        -DMI_USE_CXX=ON
        -DMI_BUILD_OBJECT=OFF
        -DMI_BUILD_TESTS=OFF
        -DMI_BUILD_STATIC=${MI_BUILD_STATIC}
        -DMI_BUILD_SHARED=${MI_BUILD_SHARED}
        -DMI_INSTALL_TOPLEVEL=ON
    OPTIONS_DEBUG
        -DMI_DEBUG_FULL=ON
    OPTIONS_RELEASE
        -DMI_DEBUG_FULL=OFF
        -DMI_NO_PADDING=ON
)

vcpkg_cmake_install()

vcpkg_copy_pdbs()

file(COPY
    "${CMAKE_CURRENT_LIST_DIR}/vcpkg-cmake-wrapper.cmake"
    "${CMAKE_CURRENT_LIST_DIR}/usage"
    DESTINATION "${CURRENT_PACKAGES_DIR}/share/${PORT}"
)
vcpkg_cmake_config_fixup(CONFIG_PATH lib/cmake/mimalloc)

if(VCPKG_LIBRARY_LINKAGE STREQUAL "dynamic")
    vcpkg_replace_string(
        "${CURRENT_PACKAGES_DIR}/include/mimalloc.h"
        "!defined(MI_SHARED_LIB)"
        "0 // !defined(MI_SHARED_LIB)"
    )
endif()
file(REMOVE_RECURSE "${CURRENT_PACKAGES_DIR}/debug/include")
file(REMOVE_RECURSE "${CURRENT_PACKAGES_DIR}/debug/share")

vcpkg_fixup_pkgconfig()

vcpkg_install_copyright(FILE_LIST "${SOURCE_PATH}/LICENSE")
