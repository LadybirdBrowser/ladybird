set(SOURCES
    Cache/CacheEntry.cpp
    Cache/CacheIndex.cpp
    Cache/DiskCache.cpp
    Cache/DiskCacheSettings.cpp
    Cache/MemoryCache.cpp
    Cache/Utilities.cpp
    ContentDisposition.cpp
    Cookie/Cookie.cpp
    Cookie/ParsedCookie.cpp
    HSTS/ParsedHSTSPolicy.cpp
    Header.cpp
    HeaderList.cpp
    HTTP.cpp
    HttpRequest.cpp
    Method.cpp
    NetworkIsolationKey.cpp
    Port.cpp
    Proxy.cpp
    StructuredFields.cpp
)

include(hsts_preload)
list(APPEND SOURCES ${HSTS_PRELOAD_SOURCES})

compile_ipc(Cookie/Cookie.ipc Cookie/CookieCodecs.h)

ladybird_lib(LibHTTP http)
target_link_libraries(LibHTTP PRIVATE LibCore LibCrypto LibDatabase LibFileSystem LibIPC LibRegex LibTextCodec LibUnicode LibURL)
