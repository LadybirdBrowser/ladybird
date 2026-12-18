set(ladybird_helper_processes
    AudioServer
    CameraServer
    Compositor
    Hub
    ImageDecoder
    MediaServer
    RequestServer
    ScreenCaptureServer
    SystemProbe
    VideoDecoderServer
    WebContent
    WebRTCClient
)

# Names the frames of crash reports in libraries that only a helper loaded. Only Linux records the files to read.
if (LINUX)
    list(APPEND ladybird_helper_processes CrashSymbolizer)
endif()

# Kills the helpers when the Browser is gone, which the kernel cannot do on macOS.
if (APPLE)
    list(APPEND ladybird_helper_processes ProcessReaper)
endif()

function(ladybird_write_entitlements path)
    set(plist "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n")
    foreach (entitlement IN LISTS ARGN)
        string(APPEND plist "\t<key>${entitlement}</key>\n\t<true/>\n")
    endforeach()
    string(APPEND plist "</dict>\n</plist>\n")
    file(CONFIGURE OUTPUT "${path}" CONTENT "${plist}" @ONLY)
endfunction()

# Writes the two entitlements files of an executable, and sets output_variable to the path of the first:
# - <name>.entitlements is what the build signs the executable with, ad hoc. It has ENTITLEMENTS and BUILD_ENTITLEMENTS,
#   and lets debuggers attach in the build types that are made for debugging.
# - <name>.release.entitlements is what a release is signed with, and is installed for whoever signs it. It has
#   ENTITLEMENTS and RELEASE_ENTITLEMENTS. The latter are those that macOS only accepts from an executable whose
#   provisioning profile allows them: it kills an executable that is signed ad hoc with one of them.
function(ladybird_generate_entitlements name output_variable)
    cmake_parse_arguments(PARSE_ARGV 2 ARG "" "" "ENTITLEMENTS;BUILD_ENTITLEMENTS;RELEASE_ENTITLEMENTS")

    set(build_entitlements ${ARG_ENTITLEMENTS} ${ARG_BUILD_ENTITLEMENTS})
    if (CMAKE_BUILD_TYPE MATCHES "Debug|RelWithDebInfo")
        list(APPEND build_entitlements com.apple.security.get-task-allow)
    endif()
    ladybird_write_entitlements("${CMAKE_CURRENT_BINARY_DIR}/${name}.entitlements" ${build_entitlements})

    set(release_entitlements_file "${CMAKE_CURRENT_BINARY_DIR}/${name}.release.entitlements")
    ladybird_write_entitlements("${release_entitlements_file}" ${ARG_ENTITLEMENTS} ${ARG_RELEASE_ENTITLEMENTS})
    install(FILES "${release_entitlements_file}" DESTINATION entitlements COMPONENT ladybird_Runtime)

    set(${output_variable} "${CMAKE_CURRENT_BINARY_DIR}/${name}.entitlements" PARENT_SCOPE)
endfunction()

# On macOS, helpers run with the hardened runtime, so the kernel refuses to run code from memory that was writable, except
# in the MAP_JIT regions where the renderers put the code that their JIT compilers generate. Library validation stays
# off, since development builds sign their libraries ad hoc, without a team identifier. Every build of the helper signs
# it, so that targeted builds keep these protections too. Release signing uses the .release.entitlements file instead:
# every library in a release bundle carries the same team identifier, so library validation stays on, and debuggers
# must not be able to attach.
function(ladybird_sign_helper_process target)
    if (NOT APPLE)
        return()
    endif()
    cmake_parse_arguments(PARSE_ARGV 1 ARG "ALLOW_JIT" "" "ENTITLEMENTS")

    set(entitlements ${ARG_ENTITLEMENTS})
    if (ARG_ALLOW_JIT)
        list(APPEND entitlements com.apple.security.cs.allow-jit)
    endif()

    # The entitlements files are named after the executable, which is how signing scripts find the file for each one.
    get_target_property(executable_name ${target} OUTPUT_NAME)
    if (NOT executable_name)
        set(executable_name ${target})
    endif()

    ladybird_generate_entitlements(${executable_name} entitlements_file
        ENTITLEMENTS ${entitlements}
        BUILD_ENTITLEMENTS com.apple.security.cs.disable-library-validation)

    ladybird_codesign_command(codesign_command "${target}" --entitlements "${entitlements_file}" -o runtime "$<TARGET_FILE:${target}>")
    add_custom_command(TARGET ${target} POST_BUILD COMMAND ${codesign_command} VERBATIM)
endfunction()
