# Note: This is equivalent to upstream x64-windows-static-md-release.cmake
include (${CMAKE_CURRENT_LIST_DIR}/../base-triplets/x64-windows.cmake)
include (${CMAKE_CURRENT_LIST_DIR}/distribution.cmake)

# Ladybird's executables are linked with /GUARD:CF, so Windows ends them on an indirect call or a longjmp() to an address
# that the objects they are linked from don't list as a valid target. Only objects compiled with /guard:cf list theirs.
# OpenSSL is left out, as its Poly1305 assembly returns pointers to its own functions, which nothing lists.
if (NOT PORT STREQUAL "openssl")
    string(APPEND VCPKG_C_FLAGS " /guard:cf")
    string(APPEND VCPKG_CXX_FLAGS " /guard:cf")
endif()
