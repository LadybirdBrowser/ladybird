set(SOURCES
    ContentSecurityPolicy/Directives/DirectiveOperations.cpp
    ContentSecurityPolicy/Directives/FetchIntegration.cpp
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
    Fetch/Infrastructure/HTTP/MIME.cpp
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
    SRI/SRI.cpp
    UpgradeInsecureRequests/AbstractOperations.cpp
    WebDriver/BiDiNetwork.cpp
)

compile_ipc(ServiceWorker/FetchEventTypes.ipc ServiceWorker/FetchEventTypesCodecs.h)
compile_ipc(ServiceWorker/ServiceWorkerFetchClient.ipc ServiceWorker/ServiceWorkerFetchClientEndpoint.h)
compile_ipc(ServiceWorker/ServiceWorkerFetchServer.ipc ServiceWorker/ServiceWorkerFetchServerEndpoint.h)
compile_ipc(ServiceWorker/ServiceWorkerResponseBodySink.ipc ServiceWorker/ServiceWorkerResponseBodySinkEndpoint.h)
compile_ipc(ServiceWorker/ServiceWorkerResponseBodySource.ipc ServiceWorker/ServiceWorkerResponseBodySourceEndpoint.h)

set(GENERATED_SOURCES
    ServiceWorker/ServiceWorkerFetchClientEndpoint.h
    ServiceWorker/ServiceWorkerFetchServerEndpoint.h
    ServiceWorker/ServiceWorkerResponseBodySinkEndpoint.h
    ServiceWorker/ServiceWorkerResponseBodySourceEndpoint.h
)

ladybird_lib(LibFetch fetch EXPLICIT_SYMBOL_EXPORT)
target_link_libraries(LibFetch PUBLIC LibWebCommon)
target_link_libraries(LibFetch PRIVATE LibCore LibCrypto LibHTTP LibIPC LibRequests LibTextCodec LibURL libweb_content_blocker_rust)

import_rust_crate(MANIFEST_PATH ContentBlocker/Rust/Cargo.toml CRATE_NAME libweb_content_blocker_rust FEATURES allocator FFI_HEADER ContentBlockerRustFFI.h)
if ((LINUX OR BSD) AND BUILD_SHARED_LIBS)
    # NB: The crate is an implementation detail of this library. Keep its symbols, including its copy of the Rust
    #     standard library, out of the dynamic symbol table, as ELF symbol interposition would otherwise let the other
    #     copies in the process bind to this one.
    target_link_options(LibFetch PRIVATE LINKER:--exclude-libs=liblibweb_content_blocker_rust.a)
endif()

get_target_property(_content_blocker_rust_lib libweb_content_blocker_rust IMPORTED_LOCATION)
set_property(SOURCE Loader/ContentBlocker.cpp APPEND PROPERTY OBJECT_DEPENDS ${_content_blocker_rust_lib})
