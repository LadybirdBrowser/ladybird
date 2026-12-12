function(ladybird_lld_version compiler linker_option result_var)
    # vcpkg evaluates a triplet for every port in one process.
    set(property_name "LADYBIRD_LLD_VERSION:${compiler}:${linker_option}")
    get_property(version GLOBAL PROPERTY "${property_name}")
    if (NOT version)
        set(version "none")
        execute_process(
            COMMAND "${compiler}" ${linker_option} -Wl,--version
            OUTPUT_VARIABLE linker_description
            ERROR_QUIET
        )
        if (linker_description MATCHES "LLD ([0-9]+(\\.[0-9]+)*)")
            set(version "${CMAKE_MATCH_1}")
        endif()
        set_property(GLOBAL PROPERTY "${property_name}" "${version}")
    endif()

    if (version STREQUAL "none")
        set(version "")
    endif()
    set(${result_var} "${version}" PARENT_SCOPE)
endfunction()
