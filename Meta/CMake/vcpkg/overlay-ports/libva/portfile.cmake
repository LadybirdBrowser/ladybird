# Ladybird: libva only loads drivers built against its own version or an older one, so a copy of our own would refuse
# the system's newer drivers and look for them in the wrong place. A system FFmpeg would also share it by soname. This
# port installs the headers, and a library under another name that loads the system's libva when it is first called.
vcpkg_from_github(
    OUT_SOURCE_PATH SOURCE_PATH
    REPO intel/libva
    REF "${VERSION}"
    SHA512 368bca5a0d3f0989a51d663e20027f7ab7c705d6204ec54a65a1457236c5930fd816b3d7618078f3495d73e944341b71a48f0fbdca4d036de0a54cee77438515
    HEAD_REF master
)

file(COPY "${CMAKE_CURRENT_LIST_DIR}/CMakeLists.txt" "${CMAKE_CURRENT_LIST_DIR}/forward.c" "${CMAKE_CURRENT_LIST_DIR}/libva.pc.in" "${CMAKE_CURRENT_LIST_DIR}/libva-drm.pc.in" DESTINATION "${SOURCE_PATH}/ladybird")

vcpkg_cmake_configure(
    SOURCE_PATH "${SOURCE_PATH}/ladybird"
    OPTIONS
        "-DLIBVA_SOURCE_DIR=${SOURCE_PATH}"
)
vcpkg_cmake_install()
vcpkg_fixup_pkgconfig()

file(REMOVE_RECURSE "${CURRENT_PACKAGES_DIR}/debug/include")

vcpkg_install_copyright(FILE_LIST "${SOURCE_PATH}/COPYING")
