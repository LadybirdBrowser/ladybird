set(SOURCES
    ContentSecurityPolicy/Directives/DirectiveOperations.cpp
    ContentSecurityPolicy/Directives/HTMLIntegration.cpp
    ContentSecurityPolicy/FetchIntegration.cpp
    ContentSecurityPolicy/HTMLIntegration.cpp
    ContentSecurityPolicy/RequestViolation.cpp
    Fetch/Engine/FetchBodyDeliveryGate.cpp
    Fetch/Engine/FetchByteChannel.cpp
    Fetch/Engine/FetchEngineRecord.cpp
    Fetch/Engine/FetchExecutor.cpp
    Fetch/Engine/InlineFetchExecutor.cpp
    Fetch/Engine/NetworkTransportHandle.cpp
    Fetch/Engine/WholeBodyRead.cpp
    Fetch/Engine/WholeBodyTransport.cpp
    Fetch/Fetching/Checks.cpp
    Fetch/Fetching/FetchEngine.cpp
    Fetch/Fetching/Fetching.cpp
    Fetch/Fetching/NetworkBodyPump.cpp
    Fetch/Fetching/NetworkObserverHooks.cpp
    Fetch/Fetching/PendingResponse.cpp
    Fetch/Fetching/RefCountedFlag.cpp
    Fetch/Fetching/RemoteClientContext.cpp
    Fetch/Fetching/RequestHeaders.cpp
    Fetch/Infrastructure/FetchParams.cpp
    Fetch/Infrastructure/FetchTimingInfo.cpp
    Fetch/Infrastructure/HTTP.cpp
    Fetch/Infrastructure/HTTP/CORS.cpp
    Fetch/Infrastructure/HTTP/FetchBody.cpp
    Fetch/Infrastructure/HTTP/Requests.cpp
    Fetch/Infrastructure/HTTP/Responses.cpp
    Fetch/Infrastructure/KeepaliveQuotaAccountant.cpp
    Fetch/Infrastructure/MimeTypeBlocking.cpp
    Fetch/Infrastructure/NetworkPartitionKey.cpp
    Fetch/Infrastructure/NoSniffBlocking.cpp
    Fetch/Infrastructure/PortBlocking.cpp
    Fetch/Infrastructure/PreflightCache.cpp
    HTML/PolicyContainerFromFetchResponse.cpp
    HTML/PotentialCORSRequest.cpp
    HTML/WorkerScriptRequests.cpp
    Loader/ContentBlocker.cpp
    Loader/GeneratedPagesLoader.cpp
    Loader/LoaderConfig.cpp
    Loader/LocalResources.cpp
    MixedContent/AbstractOperations.cpp
    ReferrerPolicy/AbstractOperations.cpp
    ServiceWorker/FetchEventChannel.cpp
    ServiceWorker/FetchEventTypes.cpp
    ServiceWorker/ResponseBodyReader.cpp
    SRI/IntegrityPolicy.cpp
    UpgradeInsecureRequests/AbstractOperations.cpp
    WebDriver/BiDiNetwork.cpp
)

compile_ipc(ServiceWorker/FetchEventTypes.ipc ServiceWorker/FetchEventTypesCodecs.h)
compile_ipc(ServiceWorker/ServiceWorkerFetchClient.ipc ServiceWorker/ServiceWorkerFetchClientEndpoint.h)
compile_ipc(ServiceWorker/ServiceWorkerFetchServer.ipc ServiceWorker/ServiceWorkerFetchServerEndpoint.h)
compile_ipc(ServiceWorker/ServiceWorkerResponseBodySink.ipc ServiceWorker/ServiceWorkerResponseBodySinkEndpoint.h)
compile_ipc(ServiceWorker/ServiceWorkerResponseBodySource.ipc ServiceWorker/ServiceWorkerResponseBodySourceEndpoint.h)

embed_as_string(
    "DirectoryPageTemplate.cpp"
    "${CMAKE_CURRENT_SOURCE_DIR}/Loader/DirectoryPage.html"
    "Loader/DirectoryPageTemplate.cpp"
    "directory_page_template"
    NAMESPACE "Web"
)
embed_as_string(
    "ErrorPageTemplate.cpp"
    "${CMAKE_CURRENT_SOURCE_DIR}/Loader/ErrorPage.html"
    "Loader/ErrorPageTemplate.cpp"
    "error_page_template"
    NAMESPACE "Web"
)

set(GENERATED_SOURCES
    Loader/DirectoryPageTemplate.cpp
    Loader/ErrorPageTemplate.cpp
    ServiceWorker/ServiceWorkerFetchClientEndpoint.h
    ServiceWorker/ServiceWorkerFetchServerEndpoint.h
    ServiceWorker/ServiceWorkerResponseBodySinkEndpoint.h
    ServiceWorker/ServiceWorkerResponseBodySourceEndpoint.h
)

ladybird_lib(LibFetch fetch EXPLICIT_SYMBOL_EXPORT)
target_link_libraries(LibFetch PUBLIC LibWebCommon)
target_link_libraries(LibFetch PRIVATE LibCore LibCrypto LibHTTP LibIPC LibRequests LibTextCodec LibURL libfetch_rust)

# LibFetch's copy of the crate gives C++ an interface to it.
import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libfetch_rust FEATURES allocator cpp FFI_HEADERS RustFFI.h ContentBlockerRustFFI.h)
# The crate calls OpenSSL through libcrypto_rust and LibUnicode through liburl_rust, which leave linking them to their
# users.
target_link_libraries(libfetch_rust INTERFACE OpenSSL::Crypto LibUnicode)
if ((LINUX OR BSD) AND BUILD_SHARED_LIBS)
    # NB: The crate is an implementation detail of this library, and other libraries carry their own copies of it. Keep
    #     its symbols, including its copy of the Rust standard library, out of the dynamic symbol table, as ELF symbol
    #     interposition would otherwise let the other copies in the process bind to this one.
    target_link_options(LibFetch PRIVATE LINKER:--exclude-libs=liblibfetch_rust.a)
endif()

get_target_property(_libfetch_rust_lib libfetch_rust IMPORTED_LOCATION)
set_property(SOURCE ContentSecurityPolicy/Directives/DirectiveOperations.cpp Fetch/Fetching/Fetching.cpp Loader/ContentBlocker.cpp SRI/IntegrityPolicy.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libfetch_rust_lib})

test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libfetch_rust LINKS_AK)
