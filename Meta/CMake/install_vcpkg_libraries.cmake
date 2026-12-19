include_guard()

# CMake collects runtime dependencies only on Windows, Linux and macOS.
set(LADYBIRD_INSTALLS_VCPKG_LIBRARIES OFF)
if (CMAKE_SYSTEM_NAME MATCHES "^(Linux|Darwin|Windows)$" AND NOT "${VCPKG_INSTALLED_DIR}" STREQUAL "")
    set(LADYBIRD_INSTALLS_VCPKG_LIBRARIES ON)
endif()

function(ladybird_vcpkg_library_directory output_variable)
    set(shared_library_subdirectory lib)
    if (WIN32)
        set(shared_library_subdirectory bin)
    endif()
    set(vcpkg_library_dir "${VCPKG_INSTALLED_DIR}/${VCPKG_TARGET_TRIPLET}/${shared_library_subdirectory}")
    if (NOT CMAKE_BUILD_TYPE MATCHES "Release|RelWithDebInfo")
        set(vcpkg_library_dir "${VCPKG_INSTALLED_DIR}/${VCPKG_TARGET_TRIPLET}/debug/${shared_library_subdirectory}")
    endif()
    set(${output_variable} "${vcpkg_library_dir}" PARENT_SCOPE)
endfunction()

function(ladybird_install_vcpkg_dlls dependency_set)
    cmake_parse_arguments(PARSE_ARGV 1 ARG "" "DESTINATION;COMPONENT" "")

    ladybird_vcpkg_library_directory(vcpkg_dll_dir)
    file(GLOB vcpkg_dll_names LIST_DIRECTORIES false RELATIVE "${vcpkg_dll_dir}" "${vcpkg_dll_dir}/*.dll")
    list(TRANSFORM vcpkg_dll_names TOLOWER)
    list(TRANSFORM vcpkg_dll_names REPLACE "([][+.*()^$?|\\\\])" "\\\\\\1")
    list(JOIN vcpkg_dll_names "|" any_vcpkg_dll_name)

    set(windows_api_sets "^(api|ext)-ms-")
    set(visual_cpp_runtime "^(msvcp|vcruntime|concrt)[0-9]")
    set(copies_next_to_the_built_binaries "${CMAKE_RUNTIME_OUTPUT_DIRECTORY}")

    install(CODE "
    if (POLICY CMP0207)
      cmake_policy(SET CMP0207 NEW)
    endif()
  "
            COMPONENT ${ARG_COMPONENT})

    install(RUNTIME_DEPENDENCY_SET ${dependency_set}
        PRE_EXCLUDE_REGEXES "${windows_api_sets}" "${visual_cpp_runtime}"
        POST_INCLUDE_REGEXES "[/\\\\](${any_vcpkg_dll_name})$"
        POST_EXCLUDE_REGEXES ".*"
        DIRECTORIES "${copies_next_to_the_built_binaries}"
        RUNTIME DESTINATION ${ARG_DESTINATION} COMPONENT ${ARG_COMPONENT}
    )
endfunction()

# Installs the shared libraries from vcpkg that the binaries in the runtime dependency set link. Call it after every
# install() that adds to the set.
function(ladybird_install_vcpkg_libraries dependency_set)
    if (WIN32)
        ladybird_install_vcpkg_dlls(${dependency_set} ${ARGN})
        return()
    endif()

    cmake_parse_arguments(PARSE_ARGV 1 ARG "" "DESTINATION;COMPONENT" "")

    ladybird_vcpkg_library_directory(vcpkg_library_dir)
    file(GLOB vcpkg_shared_libraries LIST_DIRECTORIES false
        "${vcpkg_library_dir}/*.dylib" "${vcpkg_library_dir}/*.so" "${vcpkg_library_dir}/*.so.*")

    set(system_library_regexes "")
    if (APPLE)
        # These are in the dyld shared cache rather than on disk.
        set(system_library_regexes "^/usr/lib/" "^/System/")
    endif()

    # A dependency found through a plugin's relative runpath can contain .. segments.
    install(RUNTIME_DEPENDENCY_SET ${dependency_set}
        PRE_EXCLUDE_REGEXES ${system_library_regexes}
        POST_INCLUDE_FILES ${vcpkg_shared_libraries}
        POST_EXCLUDE_REGEXES ".*"
        DIRECTORIES "${vcpkg_library_dir}"
        LIBRARY DESTINATION ${ARG_DESTINATION} COMPONENT ${ARG_COMPONENT}
    )

    # The libraries are installed under the names of the files they resolve to, yet binaries may link them through the
    # versioned links next to those files.
    install(CODE "
    set(library_install_dir \"\$ENV{DESTDIR}\${CMAKE_INSTALL_PREFIX}/${ARG_DESTINATION}\")
    file(GLOB links LIST_DIRECTORIES false \"${vcpkg_library_dir}/*\")
    foreach (link IN LISTS links)
      cmake_path(GET link FILENAME link_name)
      if (NOT IS_SYMLINK \"\${link}\" OR NOT link_name MATCHES \"\\\\.[0-9]+\\\\.dylib\$|\\\\.so\\\\.[0-9]+\")
        continue()
      endif()
      file(REAL_PATH \"\${link}\" target)
      cmake_path(GET target FILENAME target_name)
      if (EXISTS \"\${library_install_dir}/\${target_name}\" AND NOT link_name STREQUAL target_name)
        file(CREATE_LINK \"\${target_name}\" \"\${library_install_dir}/\${link_name}\" SYMBOLIC)
      endif()
    endforeach()
  "
            COMPONENT ${ARG_COMPONENT})

    # A stripping install only strips the binaries of targets. The symbols of these libraries are in the symbol files.
    if (LINUX)
        set(library_install_dir "\$ENV{DESTDIR}\${CMAKE_INSTALL_PREFIX}/${ARG_DESTINATION}")
        if (IS_ABSOLUTE "${ARG_DESTINATION}")
            set(library_install_dir "\$ENV{DESTDIR}${ARG_DESTINATION}")
        endif()
        install(CODE "
    if (CMAKE_INSTALL_DO_STRIP)
      set(library_install_dir \"${library_install_dir}\")
      file(GLOB libraries LIST_DIRECTORIES false \"${vcpkg_library_dir}/*.so\" \"${vcpkg_library_dir}/*.so.*\")
      foreach (library IN LISTS libraries)
        cmake_path(GET library FILENAME library_name)
        set(installed_library \"\${library_install_dir}/\${library_name}\")
        if (NOT IS_SYMLINK \"\${library}\" AND EXISTS \"\${installed_library}\" AND NOT IS_SYMLINK \"\${installed_library}\")
          execute_process(COMMAND \"${CMAKE_STRIP}\" \"\${installed_library}\" COMMAND_ERROR_IS_FATAL ANY)
        endif()
      endforeach()
    endif()
  "
                COMPONENT ${ARG_COMPONENT})
    endif()
endfunction()
