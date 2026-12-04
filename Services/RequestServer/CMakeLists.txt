set(SOURCES
    AIA.cpp
    AlternativeServices.cpp
    CertificateExceptions.cpp
    ConnectionFromClient.cpp
    ControlConnectionFromClient.cpp
    CURL.cpp
    DNSStreamCurl.cpp
    Request.cpp
    Resolver.cpp
    ResourceSubstitutionMap.cpp
    WebSocketImplCurl.cpp
)

if (WIN32)
    list(APPEND SOURCES RequestPipeWindows.cpp)
else()
    list(APPEND SOURCES RequestPipe.cpp)
endif()

if (LINUX)
    list(APPEND SOURCES SandboxLinux.cpp)
elseif (APPLE)
    list(APPEND SOURCES SandboxMacOS.cpp SystemTrustMacOS.cpp)
elseif (WIN32)
    list(APPEND SOURCES SystemTrustWindows.cpp)
endif()

set(GENERATED_SOURCES
    RequestClientEndpoint.h
    RequestServerControlClientEndpoint.h
    RequestServerControlEndpoint.h
    RequestServerEndpoint.h
)

add_library(requestserverservice STATIC ${SOURCES} ${GENERATED_SOURCES})
ladybird_generated_sources(requestserverservice)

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
    FEATURES ${REQUESTSERVER_SERVICE_FEATURES}
    ENVIRONMENT "PYTHON=${Python3_EXECUTABLE}")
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

test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME requestserver_service
    ENVIRONMENT "PYTHON=${Python3_EXECUTABLE}")
# The unit tests run the whole service, and so link what the executable does.
add_dependencies(requestserver_service-test AK LibUnicode LibURL)

add_executable(RequestServer main.cpp)
if (LINUX)
    target_sources(RequestServer PRIVATE SandboxLinux.cpp)
elseif (APPLE)
    target_sources(RequestServer PRIVATE SandboxMacOS.cpp)
endif()
target_include_directories(RequestServer PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)

target_include_directories(requestserverservice PRIVATE ${CMAKE_CURRENT_BINARY_DIR}/../..)
target_include_directories(requestserverservice PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)

target_link_libraries(RequestServer PRIVATE LibCore LibMain LibSandbox requestserver_service CURL::libcurl OpenSSL::Crypto OpenSSL::SSL mimalloc)
target_link_libraries(requestserverservice PUBLIC LibCore LibDNS LibHTTP LibIPC LibMain LibPlatformFeatures LibRequests LibSandbox LibWebSocket LibURL LibTextCodec CURL::libcurl)
if (APPLE)
    target_link_libraries(requestserverservice PRIVATE "-framework CoreFoundation" "-framework Security")
endif()
target_link_libraries(requestserverservice PRIVATE OpenSSL::Crypto OpenSSL::SSL)

if (WIN32)
    ladybird_windows_bin(RequestServer CONSOLE)
    # The crate takes the transport that the UI process hands over from LibIPC.
    target_link_libraries(RequestServer PRIVATE LibIPC)
    # The certificates that the system trusts are read from its certificate stores.
    target_link_libraries(requestserverservice PRIVATE crypt32)
endif()

if (${CMAKE_SYSTEM_NAME} MATCHES "SunOS")
    # Solaris has socket and networking related functions in two extra libraries
    target_link_libraries(requestserverservice PUBLIC nsl socket)
endif()
if (HAIKU)
    # Haiku has networking related functions in the network library
    target_link_libraries(RequestServer PRIVATE network)
endif()

set_target_properties(RequestServer PROPERTIES OUTPUT_NAME ladybird-net)
ladybird_sign_helper_process(RequestServer)
