/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Random.h>
#include <LibCrypto/OpenSSL.h>

#include <openssl/core_dispatch.h>
#include <openssl/core_names.h>
#include <openssl/crypto.h>
#include <openssl/evp.h>
#include <openssl/params.h>
#include <openssl/provider.h>
#include <openssl/rand.h>

// OpenSSL gives out random numbers from generators that it seeds from one generator of its own, which it seeds from
// what it calls a seed source. It has one of those for each system, and lets a program bring another, as an algorithm
// of a provider. This is such a seed source: it takes its seeds from the generator of the system that
// AK::fill_with_random() takes them from, which needs nothing opened.

namespace Crypto {

static constexpr char const* name_of_provider = "ladybird-seed-source";
static constexpr char const* name_of_seed_source = "LADYBIRD-SEED-SOURCE";

// NB: OpenSSL asks a seed source for no more than its generators need, which is far below this.
static constexpr unsigned int strength_in_bits = 1024;
static constexpr size_t most_bytes_per_request = 1 * KiB;

// There is nothing to a source that is always ready. OpenSSL still wants to be handed something that is not null.
static int s_the_seed_source;

static void* new_seed_source(void*, void*, OSSL_DISPATCH const*)
{
    return &s_the_seed_source;
}

static void free_seed_source(void*)
{
}

static int instantiate_seed_source(void*, unsigned int, int, unsigned char const*, size_t, OSSL_PARAM const*)
{
    return 1;
}

static int uninstantiate_seed_source(void*)
{
    return 1;
}

static int generate_from_seed_source(void*, unsigned char* out, size_t size, unsigned int, int, unsigned char const*, size_t)
{
    fill_with_random({ out, size });
    return 1;
}

static int reseed_seed_source(void*, int, unsigned char const*, size_t, unsigned char const*, size_t)
{
    return 1;
}

static int enable_locking_of_seed_source(void*)
{
    // NB: The generator of the system may be asked from any thread.
    return 1;
}

static int get_parameters_of_seed_source(void*, OSSL_PARAM parameters[])
{
    if (auto* parameter = OSSL_PARAM_locate(parameters, OSSL_RAND_PARAM_STATE); parameter && !OSSL_PARAM_set_int(parameter, EVP_RAND_STATE_READY))
        return 0;
    if (auto* parameter = OSSL_PARAM_locate(parameters, OSSL_RAND_PARAM_STRENGTH); parameter && !OSSL_PARAM_set_uint(parameter, strength_in_bits))
        return 0;
    if (auto* parameter = OSSL_PARAM_locate(parameters, OSSL_RAND_PARAM_MAX_REQUEST); parameter && !OSSL_PARAM_set_size_t(parameter, most_bytes_per_request))
        return 0;
    return 1;
}

static OSSL_PARAM const* parameters_of_seed_source(void*, void*)
{
    static OSSL_PARAM const s_parameters[] = {
        OSSL_PARAM_int(OSSL_RAND_PARAM_STATE, nullptr),
        OSSL_PARAM_uint(OSSL_RAND_PARAM_STRENGTH, nullptr),
        OSSL_PARAM_size_t(OSSL_RAND_PARAM_MAX_REQUEST, nullptr),
        OSSL_PARAM_END,
    };
    return s_parameters;
}

// A seed for a generator of OpenSSL, which says how many bytes it takes at least and at most.
static size_t get_seed(void*, unsigned char** out, int, size_t least_size, size_t most_size, int, unsigned char const*, size_t)
{
    if (least_size == 0 || least_size > most_size)
        return 0;
    auto* seed = static_cast<unsigned char*>(OPENSSL_secure_malloc(least_size));
    if (!seed)
        return 0;
    fill_with_random({ seed, least_size });
    *out = seed;
    return least_size;
}

static void clear_seed(void*, unsigned char* seed, size_t size)
{
    OPENSSL_secure_clear_free(seed, size);
}

static OSSL_DISPATCH const s_functions_of_seed_source[] = {
    { OSSL_FUNC_RAND_NEWCTX, reinterpret_cast<void (*)()>(new_seed_source) },
    { OSSL_FUNC_RAND_FREECTX, reinterpret_cast<void (*)()>(free_seed_source) },
    { OSSL_FUNC_RAND_INSTANTIATE, reinterpret_cast<void (*)()>(instantiate_seed_source) },
    { OSSL_FUNC_RAND_UNINSTANTIATE, reinterpret_cast<void (*)()>(uninstantiate_seed_source) },
    { OSSL_FUNC_RAND_GENERATE, reinterpret_cast<void (*)()>(generate_from_seed_source) },
    { OSSL_FUNC_RAND_RESEED, reinterpret_cast<void (*)()>(reseed_seed_source) },
    { OSSL_FUNC_RAND_ENABLE_LOCKING, reinterpret_cast<void (*)()>(enable_locking_of_seed_source) },
    { OSSL_FUNC_RAND_GETTABLE_CTX_PARAMS, reinterpret_cast<void (*)()>(parameters_of_seed_source) },
    { OSSL_FUNC_RAND_GET_CTX_PARAMS, reinterpret_cast<void (*)()>(get_parameters_of_seed_source) },
    { OSSL_FUNC_RAND_GET_SEED, reinterpret_cast<void (*)()>(get_seed) },
    { OSSL_FUNC_RAND_CLEAR_SEED, reinterpret_cast<void (*)()>(clear_seed) },
    OSSL_DISPATCH_END,
};

static OSSL_ALGORITHM const s_generators_of_provider[] = {
    { name_of_seed_source, "provider=ladybird-seed-source", s_functions_of_seed_source, nullptr },
    { nullptr, nullptr, nullptr, nullptr },
};

static OSSL_ALGORITHM const* algorithms_of_provider(void*, int operation, int* cannot_be_cached)
{
    *cannot_be_cached = 0;
    return operation == OSSL_OP_RAND ? s_generators_of_provider : nullptr;
}

static OSSL_DISPATCH const s_functions_of_provider[] = {
    { OSSL_FUNC_PROVIDER_QUERY_OPERATION, reinterpret_cast<void (*)()>(algorithms_of_provider) },
    OSSL_DISPATCH_END,
};

static int initialize_provider(OSSL_CORE_HANDLE const*, OSSL_DISPATCH const*, OSSL_DISPATCH const** functions, void** context)
{
    *functions = s_functions_of_provider;
    *context = &s_the_seed_source;
    return 1;
}

ErrorOr<void> seed_random_numbers_from_the_system()
{
    OPENSSL_TRY(OSSL_PROVIDER_add_builtin(nullptr, name_of_provider, initialize_provider));

    // NB: OpenSSL loads the provider of its own algorithms by itself only for as long as no provider is asked for.
    OPENSSL_TRY_PTR(OSSL_PROVIDER_load(nullptr, "default"));
    OPENSSL_TRY_PTR(OSSL_PROVIDER_load(nullptr, name_of_provider));

    OPENSSL_TRY(RAND_set_seed_source_type(nullptr, name_of_seed_source, nullptr));
    return {};
}

}
