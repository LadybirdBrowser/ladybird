set(SOURCES
    Authentication.cpp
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

compile_ipc(Cache/DiskCacheSettings.ipc Cache/DiskCacheSettingsCodecs.h)
compile_ipc(Cookie/Cookie.ipc Cookie/CookieCodecs.h)
compile_ipc(Cookie/ParsedCookie.ipc Cookie/ParsedCookieCodecs.h)
compile_ipc(Header.ipc HeaderCodecs.h)
compile_ipc(HSTS/ParsedHSTSPolicy.ipc HSTS/ParsedHSTSPolicyCodecs.h)
compile_ipc(Proxy.ipc ProxyCodecs.h)

# LibHTTP's copy of the crate gives C++ an interface to it.
import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libhttp_rust FEATURES allocator cpp FFI_HEADER RustFFI.h)
# The crate calls OpenSSL through libcrypto_rust, which leaves linking it to its users.
target_link_libraries(libhttp_rust INTERFACE OpenSSL::Crypto)

ladybird_lib(LibHTTP http)
target_link_libraries(LibHTTP PRIVATE LibCore LibCrypto LibFileSystem LibIPC LibRegex LibTextCodec LibUnicode LibURL libhttp_rust)
if ((LINUX OR BSD) AND BUILD_SHARED_LIBS)
    # NB: The crate is an implementation detail of this library, and other libraries carry their own copies of it. Keep
    #     its symbols, including its copy of the Rust standard library, out of the dynamic symbol table, as ELF symbol
    #     interposition would otherwise let the other copies in the process bind to this one.
    target_link_options(LibHTTP PRIVATE LINKER:--exclude-libs=liblibhttp_rust.a)
endif()
get_target_property(_libhttp_rust_lib libhttp_rust IMPORTED_LOCATION)
set_property(SOURCE Authentication.cpp Cache/Utilities.cpp Cookie/Cookie.cpp Cookie/ParsedCookie.cpp Header.cpp HeaderList.cpp HTTP.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libhttp_rust_lib})
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libhttp_rust)
