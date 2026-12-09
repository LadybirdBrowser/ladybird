function(ladybird_vendorless_clang_target_option compiler result_var)
    # vcpkg evaluates a triplet for every port in one process.
    set(property_name "LADYBIRD_VENDORLESS_CLANG_TARGET_OPTION:${compiler}")
    get_property(option GLOBAL PROPERTY "${property_name}")
    if (NOT option)
        set(option "none")
        execute_process(
            COMMAND "${compiler}" -dumpmachine
            OUTPUT_VARIABLE target
            OUTPUT_STRIP_TRAILING_WHITESPACE
            ERROR_QUIET
        )
        if (target MATCHES "^([^-]+)-([^-]+)-linux-gnu$" AND NOT CMAKE_MATCH_2 STREQUAL "unknown")
            set(candidate "--target=${CMAKE_MATCH_1}-unknown-linux-gnu")

            # Some distributions keep the runtime libraries of Clang in a directory named after its target.
            execute_process(COMMAND "${compiler}" -print-runtime-dir OUTPUT_VARIABLE runtime_directory ERROR_QUIET)
            execute_process(
                COMMAND "${compiler}" "${candidate}" -print-runtime-dir
                OUTPUT_VARIABLE runtime_directory_of_candidate
                ERROR_QUIET
            )
            if (runtime_directory STREQUAL runtime_directory_of_candidate)
                set(option "${candidate}")
            endif()
        endif()
        set_property(GLOBAL PROPERTY "${property_name}" "${option}")
    endif()

    if (option STREQUAL "none")
        set(option "")
    endif()
    set(${result_var} "${option}" PARENT_SCOPE)
endfunction()
