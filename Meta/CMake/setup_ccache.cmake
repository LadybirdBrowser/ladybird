#
# ccache setup
#

include("${CMAKE_CURRENT_LIST_DIR}/find_program.cmake")

list(APPEND COMPILERS
    "CMAKE_C_COMPILER"
    "CMAKE_CXX_COMPILER"
)
if (LADYBIRD_ENABLE_CCACHE)
    ladybird_find_program(CCACHE_PROGRAM ccache)
endif()
foreach(compiler ${COMPILERS})
    set(launcher_description "Path to a compiler launcher program, e.g. ccache")
    ladybird_forget_missing_program("${compiler}_LAUNCHER" "${launcher_description}")
    if (LADYBIRD_ENABLE_CCACHE AND CCACHE_PROGRAM)
        get_filename_component(compiler_path "${${compiler}}" REALPATH)
        get_filename_component(compiler_name "${compiler_path}" NAME)
        if (NOT ${compiler_name} MATCHES "ccache" AND NOT DEFINED CACHE{${compiler}_LAUNCHER})
            set("${compiler}_LAUNCHER" "${CCACHE_PROGRAM}" CACHE FILEPATH "${launcher_description}")
        endif()
    elseif (NOT LADYBIRD_ENABLE_CCACHE AND DEFINED CACHE{${compiler}_LAUNCHER})
        string(REGEX MATCH "^[^;]*" launcher_program "$CACHE{${compiler}_LAUNCHER}")
        get_filename_component(launcher_name "${launcher_program}" NAME)
        if (launcher_name STREQUAL "ccache" OR launcher_name STREQUAL "ccache.exe"
            OR (CCACHE_PROGRAM AND launcher_program STREQUAL CCACHE_PROGRAM))
            unset("${compiler}_LAUNCHER" CACHE)
        endif()
    endif()
    ladybird_check_program("${compiler}_LAUNCHER")
endforeach()

if (LADYBIRD_ENABLE_CCACHE AND CCACHE_PROGRAM)
    foreach (lang C CXX)
        if (CMAKE_${lang}_COMPILER_ID STREQUAL "Clang" AND CMAKE_${lang}_COMPILER_FRONTEND_VARIANT STREQUAL "MSVC")
            set(CMAKE_DEPFILE_FLAGS_${lang} "/showIncludes")
            set(CMAKE_${lang}_DEPFILE_FORMAT msvc)
        endif()
    endforeach()
endif()
