add_cxx_compile_options(-Wvla)

set(SOURCES
    OpenSSLRandom.cpp
    Authentication/HMAC.cpp
    Hash/Hash.cpp
)

ladybird_lib(LibCrypto crypto)

target_link_libraries(LibCrypto PUBLIC OpenSSL::Crypto)
