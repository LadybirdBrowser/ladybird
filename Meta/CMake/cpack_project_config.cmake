# The archives keep a relocatable layout of Ladybird's components, while the Linux packages install into a fixed
# directory and group the components into the browser package and its debug symbols package.
if (CPACK_GENERATOR MATCHES "^(DEB|RPM)$")
    set(CPACK_PACKAGING_INSTALL_PREFIX "${CPACK_LADYBIRD_PACKAGE_INSTALL_PREFIX}")
    set(CPACK_PACKAGE_RELOCATABLE OFF)
    set(CPACK_COMPONENT_LADYBIRD_RUNTIME_GROUP Browser)
    set(CPACK_COMPONENT_LADYBIRD_SYSTEMINTEGRATION_GROUP Browser)
    set(CPACK_COMPONENT_LADYBIRD_SYSTEMSYMBOLS_GROUP DebugSymbols)
    set(CPACK_PRE_BUILD_SCRIPTS "${CMAKE_CURRENT_LIST_DIR}/cpack_package_format.cmake")
endif()

if (CPACK_GENERATOR STREQUAL "INNOSETUP")
    set(only_component_that_the_installer_installs ladybird_Runtime)
    list(GET CPACK_INSTALL_CMAKE_PROJECTS 0 build_directory)
    list(GET CPACK_INSTALL_CMAKE_PROJECTS 1 project_name)
    set(CPACK_MONOLITHIC_INSTALL ON)
    set(CPACK_INSTALL_CMAKE_PROJECTS "${build_directory}" "${project_name}" "${only_component_that_the_installer_installs}" /)

    set(CPACK_PACKAGE_NAME "Ladybird")
    set(CPACK_PACKAGE_INSTALL_DIRECTORY "Ladybird")
    set(CPACK_PACKAGE_EXECUTABLES "ladybird;Ladybird")
    set(CPACK_CREATE_DESKTOP_LINKS ladybird)

    set(oldest_windows_that_qt_runs_on 10.0.17763)
    set(installed_browser "{app}\\${CPACK_LADYBIRD_EXECUTABLE_DIRECTORY}\\ladybird.exe")

    set(CPACK_INNOSETUP_SETUP_AppId "org.ladybird.Ladybird")
    set(CPACK_INNOSETUP_SETUP_AppMutex "${CPACK_LADYBIRD_MUTEX_HELD_WHILE_RUNNING}")
    set(CPACK_INNOSETUP_SETUP_ArchitecturesAllowed x64compatible)
    set(CPACK_INNOSETUP_SETUP_ArchitecturesInstallIn64BitMode x64compatible)
    set(CPACK_INNOSETUP_SETUP_MinVersion ${oldest_windows_that_qt_runs_on})
    set(CPACK_INNOSETUP_SETUP_PrivilegesRequired lowest)
    set(CPACK_INNOSETUP_SETUP_PrivilegesRequiredOverridesAllowed dialog)
    set(CPACK_INNOSETUP_SETUP_DisableProgramGroupPage ON)
    set(CPACK_INNOSETUP_SETUP_UninstallDisplayIcon "${installed_browser}")
    set(CPACK_INNOSETUP_SETUP_ChangesAssociations ON)
    set(CPACK_INNOSETUP_SETUP_Compression lzma2/max)
    set(CPACK_INNOSETUP_SETUP_SolidCompression ON)
    set(CPACK_INNOSETUP_ICON_FILE "${CPACK_LADYBIRD_WINDOWS_ICON}")
    set(CPACK_INNOSETUP_PROGRAM_MENU_FOLDER .)
    set(CPACK_INNOSETUP_IGNORE_LICENSE_PAGE ON)
    set(CPACK_INNOSETUP_USE_MODERN_WIZARD ON)
    set(CPACK_INNOSETUP_RUN_EXECUTABLES ladybird)

    file(TO_NATIVE_PATH "${CPACK_LADYBIRD_EXECUTABLE_DIRECTORY}" CPACK_INNOSETUP_DEFINE_DirectoryOfExecutables)
    file(TO_NATIVE_PATH "${CPACK_LADYBIRD_RESOURCE_DIRECTORY}" CPACK_INNOSETUP_DEFINE_DirectoryOfResources)
    set(CPACK_INNOSETUP_DEFINE_InstalledBrowser "${installed_browser}")
    set(CPACK_INNOSETUP_DEFINE_ApplicationName "${CPACK_LADYBIRD_WINDOWS_APPLICATION_NAME}")
    set(CPACK_INNOSETUP_DEFINE_ApplicationDescription "${CPACK_LADYBIRD_WINDOWS_APPLICATION_DESCRIPTION}")
    set(CPACK_INNOSETUP_DEFINE_ProgId "${CPACK_LADYBIRD_WINDOWS_PROG_ID}")
    set(CPACK_INNOSETUP_EXTRA_SCRIPTS
        "${CMAKE_CURRENT_LIST_DIR}/innosetup_remove_previous_version.iss"
        "${CMAKE_CURRENT_LIST_DIR}/innosetup_register_browser.iss"
    )
endif()

# A Linux package targets the ABI of the distribution that built it, so its version names that distribution version:
# Debian packages like Ubuntu's backports do, RPM packages with the dist tag of rpmbuild. Builds for several versions
# of a distribution can then share a repository, and upgrading the distribution also moves Ladybird to the build for it.
if (CPACK_GENERATOR STREQUAL "DEB")
    file(STRINGS /etc/os-release os_release REGEX "^(ID|VERSION_ID)=")
    foreach (line IN LISTS os_release)
        if (line MATCHES "^(ID|VERSION_ID)=\"?([^\"]*)\"?$")
            set(os_release_${CMAKE_MATCH_1} "${CMAKE_MATCH_2}")
        endif()
    endforeach()
    set(CPACK_DEBIAN_PACKAGE_RELEASE "1~${os_release_ID}${os_release_VERSION_ID}")
    set(CPACK_DEBIAN_DEBUGSYMBOLS_PACKAGE_DEPENDS
        "ladybird (= ${CPACK_PACKAGE_VERSION}-${CPACK_DEBIAN_PACKAGE_RELEASE})")
endif()
