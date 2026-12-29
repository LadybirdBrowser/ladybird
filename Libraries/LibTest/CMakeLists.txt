add_library(LibTestMain OBJECT TestMain.cpp AssertionHandler.cpp)
target_link_libraries(LibTestMain PUBLIC GenericClangPlugin)

set(SOURCES
    SocketPair.cpp
    TemporaryDirectory.cpp
    TestSuite.cpp
)

add_library(LibTest ${SOURCES})
ladybird_generate_export_header(LibTest test)
target_link_libraries(LibTest PRIVATE AK LibCore LibFileSystem LibThreading)
set_target_properties(LibTest PROPERTIES OUTPUT_NAME lagom-test)
ladybird_deploy_vcpkg_dlls(LibTest)
