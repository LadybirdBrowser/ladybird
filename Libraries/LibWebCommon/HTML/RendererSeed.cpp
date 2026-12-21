/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Endian.h>
#include <AK/Random.h>
#include <LibCrypto/Authentication/HMAC.h>
#include <LibWebCommon/HTML/RendererSeed.h>

namespace Web::HTML {

RendererSeed generate_renderer_seed()
{
    return get_random<RendererSeed>();
}

// HMAC-SHA-256(seed, label || namespace ID || local ID), with both IDs as 8 big-endian bytes. Each derivation has a label
// of its own, and a change to one takes a new label.
static Crypto::Hash::Digest derive(RendererSeed const& seed, StringView label, CrossProcessId document_id)
{
    auto namespace_id = AK::convert_between_host_and_big_endian(document_id.namespace_id);
    auto local_id = AK::convert_between_host_and_big_endian(document_id.local_id);
    auto message = MUST(ByteBuffer::copy(label.bytes()));
    message.append(&namespace_id, sizeof(namespace_id));
    message.append(&local_id, sizeof(local_id));
    return MUST(Crypto::Authentication::hmac(Crypto::Hash::HashKind::SHA256, seed.span(), message.bytes()));
}

URL::Origin::OpaqueData::Nonce derive_sandboxed_origin_nonce(RendererSeed const& seed, CrossProcessId document_id)
{
    auto mac = derive(seed, "ladybird sandboxed origin nonce v1"sv, document_id);
    URL::Origin::OpaqueData::Nonce nonce;
    mac.bytes().trim(nonce.size()).copy_to(nonce.span());
    return nonce;
}

EnvironmentId derive_environment_id(RendererSeed const& seed, CrossProcessId document_id)
{
    auto mac = derive(seed, "ladybird environment id v1"sv, document_id);
    Array<u8, 16> bytes;
    mac.bytes().trim(bytes.size()).copy_to(bytes.span());
    return EnvironmentId::from_uuid_bytes(bytes);
}

}
