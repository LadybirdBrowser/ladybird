# The debug macros of the service turn on the features of the crate that compile its debug output in.
set(REQUESTSERVER_SERVICE_FEATURES allocator)
if (CURL_DEBUG)
    list(APPEND REQUESTSERVER_SERVICE_FEATURES curl-debug)
endif()
if (REQUESTSERVER_DEBUG)
    list(APPEND REQUESTSERVER_SERVICE_FEATURES requestserver-debug)
endif()
if (REQUESTSERVER_WIRE_DEBUG)
    list(APPEND REQUESTSERVER_SERVICE_FEATURES wire-debug)
endif()

import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME requestserver_service
    FEATURES ${REQUESTSERVER_SERVICE_FEATURES})
# The crate calls into the C++ that the URL parser of liburl_rust leans on.
target_link_libraries(requestserver_service INTERFACE LibURL LibUnicode LibRegex CURL::libcurl)
if (CMAKE_VERSION VERSION_GREATER_EQUAL 4.3.1)
    target_link_libraries(requestserver_service INTERFACE SQLite3::SQLite3)
else()
    target_link_libraries(requestserver_service INTERFACE SQLite::SQLite3)
endif()

if (APPLE)
    # The system decides which certificates are trusted.
    target_link_libraries(requestserver_service INTERFACE "-framework CoreFoundation" "-framework Security")
endif()

# The service's tests run it whole, which they need the shared libraries of the build for.
if (RUST_TESTS_CAN_LINK_CXX_LIBRARIES)
    test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME requestserver_service FEATURES test-support)
endif()
# The unit tests run the whole service, and so link what the executable does.
add_rust_test_dependencies(requestserver_service AK LibUnicode LibURL)

add_executable(RequestServer main.cpp ThirdPartyAllocator.cpp)
if (LINUX)
    target_sources(RequestServer PRIVATE CertificateBundleLinux.cpp SandboxLinux.cpp)
elseif (APPLE)
    target_sources(RequestServer PRIVATE SandboxMacOS.cpp)
endif()
target_include_directories(RequestServer PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)

target_link_libraries(RequestServer PRIVATE LibCore LibMain LibSandbox requestserver_service CURL::libcurl OpenSSL::Crypto OpenSSL::SSL)

if (WIN32)
    ladybird_windows_bin(RequestServer CONSOLE)
    # The crate takes the transport that the UI process hands over from LibIPC.
    target_link_libraries(RequestServer PRIVATE LibIPC)
endif()

if (${CMAKE_SYSTEM_NAME} MATCHES "SunOS")
    # Solaris has socket and networking related functions in two extra libraries
    target_link_libraries(RequestServer PRIVATE nsl socket)
endif()
if (HAIKU)
    # Haiku has networking related functions in the network library
    target_link_libraries(RequestServer PRIVATE network)
endif()

set_target_properties(RequestServer PROPERTIES OUTPUT_NAME ladybird-net)
ladybird_sign_helper_process(RequestServer)
