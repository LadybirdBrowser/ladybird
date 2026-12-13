include(cmake/ResourceFiles.cmake)

if (APPLE)
    ladybird_generate_entitlements(ladybird LADYBIRD_ENTITLEMENTS_FILE
        ENTITLEMENTS
            com.apple.security.device.camera
            com.apple.security.device.audio-input
            com.apple.security.device.bluetooth
            com.apple.security.personal-information.location
        RELEASE_ENTITLEMENTS
            com.apple.developer.web-browser.public-key-credential)

    # Icon Composer icons need the asset catalog compiler from Xcode 26 or later.
    execute_process(COMMAND xcrun actool --version OUTPUT_VARIABLE actool_version ERROR_QUIET)
    if (actool_version MATCHES "<key>short-bundle-version</key>[ \t\r\n]*<string>([0-9]+)" AND CMAKE_MATCH_1 GREATER_EQUAL 26)
        set(LADYBIRD_COMPILE_ICON_COMPOSER_ICON TRUE)
        set(LADYBIRD_ICON_COMPOSER_PLIST_ENTRY "<key>CFBundleIconName</key>\n        <string>AppIcon</string>")
    else()
        set(LADYBIRD_ICON_COMPOSER_PLIST_ENTRY "")
        message(STATUS "actool is older than Xcode 26, so the app bundle only gets the flat icon")
    endif()

    set(LADYBIRD_SPARKLE_PLIST_ENTRIES "")

    # NB: The application bundle is put together here rather than by CMake, which would name the bundle after the
    #     executable. The executable shares its lowercase name with the other platforms, so that pgrep finds it along
    #     with the helpers, which live next to it.
    set(LADYBIRD_BUNDLE_DIR "${CMAKE_RUNTIME_OUTPUT_DIRECTORY}/Ladybird.app")
endif()

if (APPLE AND LADYBIRD_ENABLE_SPARKLE)
    set(LADYBIRD_SPARKLE_FEED_URL "https://download.ladybird.org/macos/appcast.xml" CACHE STRING "The appcast that Sparkle finds updates in")
    set(LADYBIRD_SPARKLE_PUBLIC_KEY "30mib/1Ke84cNc8KkKajhTkCP9Zu3iZRgophONX53Ik=" CACHE STRING "The public EdDSA key, in base64, that the appcast and its updates are signed with")

    # The feed URL goes into the Info.plist as XML text, so a query string's & has to be escaped.
    set(sparkle_feed_url_xml "${LADYBIRD_SPARKLE_FEED_URL}")
    string(REPLACE "&" "&amp;" sparkle_feed_url_xml "${sparkle_feed_url_xml}")
    string(REPLACE "<" "&lt;" sparkle_feed_url_xml "${sparkle_feed_url_xml}")
    string(REPLACE ">" "&gt;" sparkle_feed_url_xml "${sparkle_feed_url_xml}")

    # Sparkle verifies the appcast, and each update before it unpacks it, with the key. It only looks for updates when
    # the user asks, and so never asks whether it may look by itself.
    foreach (entry IN ITEMS
        "<key>SUFeedURL</key>\n        <string>${sparkle_feed_url_xml}</string>"
        "<key>SUPublicEDKey</key>\n        <string>${LADYBIRD_SPARKLE_PUBLIC_KEY}</string>"
        "<key>SURequireSignedFeed</key>\n        <true/>"
        "<key>SUVerifyUpdateBeforeExtraction</key>\n        <true/>"
        "<key>SUEnableAutomaticChecks</key>\n        <false/>"
    )
        string(APPEND LADYBIRD_SPARKLE_PLIST_ENTRIES "${entry}\n        ")
    endforeach()
endif()

function(create_ladybird_bundle target_name)
    set_target_properties(${target_name} PROPERTIES
        OUTPUT_NAME "ladybird"
        WIN32_EXECUTABLE TRUE
    )

    if (APPLE)
        set(bundle_dir "${LADYBIRD_BUNDLE_DIR}")
        set_target_properties(${target_name} PROPERTIES RUNTIME_OUTPUT_DIRECTORY "${bundle_dir}/Contents/MacOS")

        set(MACOSX_BUNDLE_GUI_IDENTIFIER ${LADYBIRD_BUNDLE_IDENTIFIER})
        set(MACOSX_BUNDLE_BUNDLE_VERSION ${LADYBIRD_BROWSER_VERSION})
        set(MACOSX_BUNDLE_SHORT_VERSION_STRING ${LADYBIRD_BROWSER_VERSION})
        set(info_plist "${CMAKE_CURRENT_BINARY_DIR}/${target_name}-Info.plist")
        configure_file("${LADYBIRD_SOURCE_DIR}/UI/Info.plist" "${info_plist}")
        set_property(TARGET ${target_name} APPEND PROPERTY LINK_DEPENDS "${info_plist}")
        add_custom_command(TARGET ${target_name} POST_BUILD
            COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${info_plist}" "${bundle_dir}/Contents/Info.plist"
            VERBATIM
        )

        # The bundle's icon is made after linking, so a changed icon relinks the target.
        set(app_icon_images)
        foreach (size IN ITEMS 16 32 128 256 512)
            list(APPEND app_icon_images
                "${LADYBIRD_SOURCE_DIR}/UI/Icons/macos/app_icon.iconset/icon_${size}x${size}.png"
                "${LADYBIRD_SOURCE_DIR}/UI/Icons/macos/app_icon.iconset/icon_${size}x${size}@2x.png"
            )
        endforeach()
        set_property(TARGET ${target_name} APPEND PROPERTY LINK_DEPENDS ${app_icon_images})

        add_custom_command(TARGET ${target_name} POST_BUILD
            COMMAND "${CMAKE_COMMAND}" -E make_directory "${bundle_dir}/Contents/Resources"
            COMMAND "iconutil" --convert icns "${LADYBIRD_SOURCE_DIR}/UI/Icons/macos/app_icon.iconset" --output "${bundle_dir}/Contents/Resources/app_icon.icns"
        )

        # macOS 26 and later show the Icon Composer icon from the asset catalog, which adapts to the system's icon
        # styles. Earlier versions show the flat app_icon.icns.
        if (LADYBIRD_COMPILE_ICON_COMPOSER_ICON)
            set(icon_composer_icon "${LADYBIRD_SOURCE_DIR}/UI/Icons/macos/AppIcon.icon")
            set_property(TARGET ${target_name} APPEND PROPERTY LINK_DEPENDS
                "${icon_composer_icon}/icon.json"
                "${icon_composer_icon}/Assets/mark.svg"
                "${icon_composer_icon}/Assets/mark-dark.svg"
                "${icon_composer_icon}/Assets/mark-mono.svg"
            )

            set(asset_catalog_dir "${CMAKE_CURRENT_BINARY_DIR}/${target_name}_asset_catalog")
            add_custom_command(TARGET ${target_name} POST_BUILD
                COMMAND "${CMAKE_COMMAND}" -E make_directory "${asset_catalog_dir}"
                COMMAND "${CMAKE_COMMAND}"
                    "-DLOG=${CMAKE_CURRENT_BINARY_DIR}/${target_name}-actool.log"
                    -P "${LADYBIRD_SOURCE_DIR}/Meta/CMake/run_quiet.cmake"
                    --
                    xcrun actool "${icon_composer_icon}" --compile "${asset_catalog_dir}"
                    --app-icon AppIcon --platform macosx --target-device mac
                    --minimum-deployment-target "${CMAKE_OSX_DEPLOYMENT_TARGET}"
                    --output-partial-info-plist "${asset_catalog_dir}/partial.plist"
                    --errors --warnings --output-format human-readable-text
                COMMAND "${CMAKE_COMMAND}" -E copy "${asset_catalog_dir}/Assets.car" "${bundle_dir}/Contents/Resources/Assets.car"
                VERBATIM
            )
        endif()

        if (LADYBIRD_ENABLE_SPARKLE)
            # Sparkle installs updates with programs of its own in its framework, which are signed before the app.
            get_target_property(sparkle_framework unofficial::sparkle::Sparkle IMPORTED_LOCATION)
            set(bundled_sparkle_framework "${bundle_dir}/Contents/Frameworks/Sparkle.framework")
            set_property(TARGET ${target_name} APPEND PROPERTY BUILD_RPATH "@executable_path/../Frameworks")
            set_property(TARGET ${target_name} APPEND PROPERTY INSTALL_RPATH "@executable_path/../Frameworks")

            ladybird_codesign_command(sparkle_autoupdate_codesign_command "${target_name}-sparkle-autoupdate" -o runtime "${bundled_sparkle_framework}/Versions/B/Autoupdate")
            ladybird_codesign_command(sparkle_updater_codesign_command "${target_name}-sparkle-updater" -o runtime "${bundled_sparkle_framework}/Versions/B/Updater.app")
            ladybird_codesign_command(sparkle_codesign_command "${target_name}-sparkle" "${bundled_sparkle_framework}")

            add_custom_command(TARGET ${target_name} POST_BUILD
                COMMAND "${CMAKE_COMMAND}" -E rm -rf "${bundled_sparkle_framework}"
                COMMAND "${CMAKE_COMMAND}" -E make_directory "${bundle_dir}/Contents/Frameworks"
                COMMAND ditto "${sparkle_framework}" "${bundled_sparkle_framework}"
                COMMAND "${CMAKE_COMMAND}" -E rm -rf
                    "${bundled_sparkle_framework}/Headers" "${bundled_sparkle_framework}/Versions/B/Headers"
                    "${bundled_sparkle_framework}/PrivateHeaders" "${bundled_sparkle_framework}/Versions/B/PrivateHeaders"
                    "${bundled_sparkle_framework}/Modules" "${bundled_sparkle_framework}/Versions/B/Modules"
                COMMAND ${sparkle_autoupdate_codesign_command}
                COMMAND ${sparkle_updater_codesign_command}
                COMMAND ${sparkle_codesign_command}
                VERBATIM
            )
        else()
            add_custom_command(TARGET ${target_name} POST_BUILD
                COMMAND "${CMAKE_COMMAND}" -E rm -rf "${bundle_dir}/Contents/Frameworks/Sparkle.framework"
                VERBATIM
            )
        endif()

        # NB: The install does not copy this symlink, but it makes the bundle in the build directory *NOT* relocatable.
        add_custom_command(TARGET ${target_name} POST_BUILD
            COMMAND "${CMAKE_COMMAND}" -E create_symlink "${CMAKE_LIBRARY_OUTPUT_DIRECTORY}" "${bundle_dir}/Contents/lib"
        )

        ladybird_codesign_command(codesign_command "${target_name}" --entitlements "${LADYBIRD_ENTITLEMENTS_FILE}" -v "${bundle_dir}")
        add_custom_command(TARGET ${target_name} POST_BUILD COMMAND ${codesign_command} VERBATIM)
    endif()

    if (WIN32)
        set(icon_generator "${LADYBIRD_SOURCE_DIR}/Meta/Generators/generate_windows_icon.py")
        set(icon_images)
        foreach (image IN ITEMS icon_16x16 icon_32x32 icon_32x32@2x icon_128x128 icon_256x256)
            list(APPEND icon_images "${LADYBIRD_SOURCE_DIR}/UI/Icons/macos/app_icon.iconset/${image}.png")
        endforeach()

        set(LADYBIRD_WINDOWS_ICON "${CMAKE_CURRENT_BINARY_DIR}/${target_name}.ico")
        set_property(GLOBAL PROPERTY LADYBIRD_WINDOWS_ICON "${LADYBIRD_WINDOWS_ICON}")
        add_custom_command(
            OUTPUT "${LADYBIRD_WINDOWS_ICON}"
            COMMAND "${Python3_EXECUTABLE}" "${icon_generator}" -o "${LADYBIRD_WINDOWS_ICON}" ${icon_images}
            DEPENDS "${icon_generator}" ${icon_images}
            COMMENT "Packing the icon of ${target_name}"
            VERBATIM
        )

        string(REGEX MATCHALL "[0-9]+" file_version_parts "${LADYBIRD_BROWSER_VERSION}")
        list(APPEND file_version_parts 0 0 0 0)
        list(SUBLIST file_version_parts 0 4 file_version_parts)
        list(JOIN file_version_parts "," LADYBIRD_WINDOWS_FILE_VERSION)

        set(resource_script "${CMAKE_CURRENT_BINARY_DIR}/${target_name}.rc")
        configure_file("${LADYBIRD_SOURCE_DIR}/UI/ladybird.rc.in" "${resource_script}" @ONLY)
        set_source_files_properties("${resource_script}" PROPERTIES OBJECT_DEPENDS "${LADYBIRD_WINDOWS_ICON}")
        target_sources(${target_name} PRIVATE "${resource_script}")

        set(mutex_held_while_running "org.ladybird.Ladybird.Running")
        set_property(GLOBAL PROPERTY LADYBIRD_MUTEX_HELD_WHILE_RUNNING "${mutex_held_while_running}")
        target_compile_definitions(${target_name} PRIVATE LADYBIRD_MUTEX_HELD_WHILE_RUNNING="${mutex_held_while_running}")
    endif()

    if (APPLE)
        set(resource_base_dir "${LADYBIRD_BUNDLE_DIR}/Contents/Resources")
    else()
        set(resource_base_dir "${CMAKE_BINARY_DIR}/${IN_BUILD_PREFIX}${CMAKE_INSTALL_DATADIR}/Lagom")
    endif()

    copy_resources_to_build(${resource_base_dir} ${target_name})
endfunction()

add_subdirectory("Qt")

if (NOT TARGET ladybird)
    message(FATAL_ERROR "UI Framework selection must declare a ladybird target")
endif()

if (TARGET ladybird_impl)
    set(LADYBIRD_TARGET ladybird_impl PUBLIC)
else()
    set(LADYBIRD_TARGET ladybird PRIVATE)
endif()

set(LADYBIRD_LIBS AK LibCore LibGfx LibIPC LibMain LibThreading LibWebView LibURL LibWakeLock LibGamepad hubipc)
# NB: Where the Hub is a process of its own, the UI must not be able to reach into it.
if (LINUX OR APPLE)
    target_compile_definitions(${LADYBIRD_TARGET} LADYBIRD_HUB_IN_OWN_PROCESS)
else()
    list(APPEND LADYBIRD_LIBS hubservice)
endif()
target_link_libraries(${LADYBIRD_TARGET} ${LADYBIRD_LIBS})
target_link_libraries(${LADYBIRD_TARGET} OpenSSL::Crypto OpenSSL::SSL)

if (WIN32)
    set(windows_application_name "Ladybird")
    set(windows_application_description "A truly independent web browser")
    set(windows_prog_id "LadybirdHTML")
    set_property(GLOBAL PROPERTY LADYBIRD_WINDOWS_APPLICATION_NAME "${windows_application_name}")
    set_property(GLOBAL PROPERTY LADYBIRD_WINDOWS_APPLICATION_DESCRIPTION "${windows_application_description}")
    set_property(GLOBAL PROPERTY LADYBIRD_WINDOWS_PROG_ID "${windows_prog_id}")
    target_compile_definitions(${LADYBIRD_TARGET}
        LADYBIRD_WINDOWS_APPLICATION_NAME="${windows_application_name}"
        LADYBIRD_WINDOWS_APPLICATION_DESCRIPTION="${windows_application_description}"
        LADYBIRD_WINDOWS_PROG_ID="${windows_prog_id}"
    )
endif()

target_include_directories(${LADYBIRD_TARGET} ${CMAKE_CURRENT_BINARY_DIR})
target_include_directories(${LADYBIRD_TARGET} ${LADYBIRD_SOURCE_DIR})
target_include_directories(${LADYBIRD_TARGET} ${LADYBIRD_SOURCE_DIR}/Services/)

if(WIN32)
    target_link_libraries(${LADYBIRD_TARGET} LibDevTools)
endif()

function(set_helper_process_properties)
    set(targets ${ARGV})
    if (APPLE OR WIN32)
        # Store helper processes in the same bundle directory as the main application
        set_target_properties(${targets} PROPERTIES RUNTIME_OUTPUT_DIRECTORY "$<TARGET_FILE_DIR:ladybird>")
    else()
        set_target_properties(${targets} PROPERTIES RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/${IN_BUILD_PREFIX}${CMAKE_INSTALL_LIBEXECDIR}")
    endif()
endfunction()

set(run_environment "LADYBIRD_SOURCE_DIR=${LADYBIRD_SOURCE_DIR}")
if (WIN32)
    list(APPEND run_environment "LADYBIRD_ATTACH_CONSOLE=1")
endif()

add_custom_target(run
    COMMAND "${CMAKE_COMMAND}" -E env ${run_environment} "$<TARGET_FILE:ladybird>" $ENV{LAGOM_ARGS}
    USES_TERMINAL
    VERBATIM
)

if (APPLE)
    add_custom_target(debug-ladybird
        COMMAND "${CMAKE_COMMAND}" -E env "LADYBIRD_SOURCE_DIR=${LADYBIRD_SOURCE_DIR}" lldb "${LADYBIRD_BUNDLE_DIR}"
        USES_TERMINAL
    )
else()
    add_custom_target(debug-ladybird
        COMMAND "${CMAKE_COMMAND}" -E env "LADYBIRD_SOURCE_DIR=${LADYBIRD_SOURCE_DIR}" gdb "$<TARGET_FILE:ladybird>"
        USES_TERMINAL
    )
endif()

add_dependencies(ladybird ${ladybird_helper_processes})
# FIXME: Increase support for building targets on Windows
if (NOT WIN32)
    add_dependencies(WebDriver ladybird)
endif()

set_helper_process_properties(${ladybird_helper_processes})
if (APPLE)
    set_helper_process_properties(WebDriver)

    # WebDriver and the helpers can link into the bundle after ladybird has signed it — and that leaves the seal stale
    # until something later relinks ladybird. Sign once more with everything in place.
    set(bundle_signed_stamp "${CMAKE_CURRENT_BINARY_DIR}/ladybird_bundle_signed.stamp")
    get_property(resource_outputs GLOBAL PROPERTY LADYBIRD_RESOURCE_OUTPUTS)
    ladybird_codesign_command(codesign_command ladybird-bundle --entitlements "${LADYBIRD_ENTITLEMENTS_FILE}" -v "${LADYBIRD_BUNDLE_DIR}")

    add_custom_command(
        OUTPUT "${bundle_signed_stamp}"
        COMMAND ${codesign_command}
        COMMAND "${CMAKE_COMMAND}" -E touch "${bundle_signed_stamp}"
        DEPENDS ladybird WebDriver ${ladybird_helper_processes} "${LADYBIRD_ENTITLEMENTS_FILE}" ${resource_outputs}
        VERBATIM
    )
    add_custom_target(sign_ladybird_bundle ALL DEPENDS "${bundle_signed_stamp}")
endif()

if(NOT CMAKE_SKIP_INSTALL_RULES)
    include(cmake/InstallRules.cmake)
endif()
