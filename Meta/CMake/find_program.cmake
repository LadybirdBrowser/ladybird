# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause
#

include_guard(GLOBAL)

function(_ladybird_get_program_path result_var variable)
    # A compiler launcher can have arguments after its path.
    string(REGEX REPLACE ";.*" "" path "$CACHE{${variable}}")
    # find_program() only takes a name for a path if it has a forward slash.
    if (IS_ABSOLUTE "${path}")
        cmake_path(SET path "${path}")
    endif()
    set(${result_var} "${path}" PARENT_SCOPE)
endfunction()

function(_ladybird_program_is_missing result_var variable)
    _ladybird_get_program_path(path ${variable})
    set(is_missing FALSE)
    if (IS_ABSOLUTE "${path}")
        set(CMAKE_FIND_REQUIRED OFF)
        find_program(program NAMES "${path}" NO_CACHE NO_DEFAULT_PATH)
        if (NOT program)
            set(is_missing TRUE)
        endif()
    endif()
    set(${result_var} ${is_missing} PARENT_SCOPE)
endfunction()

# Forgets a cached path that leads to no program anymore, if the description shows that it wasn't the user who set it.
function(ladybird_forget_missing_program variable description)
    _ladybird_program_is_missing(is_missing ${variable})
    get_property(cached_description CACHE ${variable} PROPERTY HELPSTRING)
    if (is_missing AND cached_description STREQUAL description)
        message(STATUS "$CACHE{${variable}} is no longer a program, so ${variable} is set anew")
        unset(${variable} CACHE)
    endif()
endfunction()

# Fails if the path leads to no program, and otherwise has the build run CMake again once it changes or is gone.
function(ladybird_check_program variable)
    _ladybird_program_is_missing(is_missing ${variable})
    if (is_missing)
        message(FATAL_ERROR "${variable} is set to $CACHE{${variable}}, which is not a program. Set it to "
            "another program, or have CMake look for one with -U${variable}.")
    endif()
    _ladybird_get_program_path(path ${variable})
    if (IS_ABSOLUTE "${path}")
        set_property(DIRECTORY "${CMAKE_SOURCE_DIR}" APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${path}")
    endif()
endfunction()

# Does what find_program() does, but looks again for a program that is no longer where an earlier run of CMake found it.
function(ladybird_find_program variable)
    # This is how find_program() describes the variables that it sets.
    ladybird_forget_missing_program(${variable} "Path to a program.")
    ladybird_check_program(${variable})

    get_property(description CACHE ${variable} PROPERTY HELPSTRING)
    find_program(${variable} ${ARGN})
    # find_program() replaces the description of a variable that was set without a type.
    if (description)
        set_property(CACHE ${variable} PROPERTY HELPSTRING "${description}")
    endif()
    ladybird_check_program(${variable})
endfunction()
