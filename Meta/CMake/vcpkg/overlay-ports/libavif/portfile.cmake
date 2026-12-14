# FIXME: Drop this patch once libavif merges its static libraries with the MSVC tools under clang-cl.
# NB: This is vcpkg's own libavif port with one more patch. To update libavif, update the version in vcpkg.json here.
set(ladybird_libavif_patch "${CMAKE_CURRENT_LIST_DIR}/merge-static-libs-with-msvc-tools-for-clang-cl.patch")
set(CURRENT_PORT_DIR "${VCPKG_ROOT_DIR}/ports/libavif")

macro(vcpkg_from_github)
    _vcpkg_from_github(${ARGN} PATCHES "${ladybird_libavif_patch}")
endmacro()

include("${CURRENT_PORT_DIR}/portfile.cmake")
