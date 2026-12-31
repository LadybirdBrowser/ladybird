/*
 * Copyright (c) 2024-2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Random.h>
#include <LibURL/Origin.h>
#include <LibURL/Parser.h>
#include <LibURL/Site.h>

namespace URL {

Origin Origin::create_opaque()
{
    return Origin { OpaqueData { get_random<OpaqueData::Nonce>(), OpaqueData::Type::Standard } };
}

// https://whatpr.org/html/13110/browsers.html#create-an-opaque-origin
Origin Origin::create_an_opaque_origin(Optional<Origin> const& source, OpaqueData::Type type, Optional<OpaqueData::Nonce> given_nonce)
{
    auto nonce = given_nonce.value_or_lazy_evaluated([] { return get_random<OpaqueData::Nonce>(); });

    // 1. If source is an opaque origin, then return a new opaque origin whose precursor origin is source's precursor origin.
    if (source.has_value() && source->is_opaque())
        return Origin { OpaqueData { nonce, type, source->opaque_data().precursor } };

    // 2. Return a new opaque origin whose precursor origin is source.
    Optional<Tuple> precursor;
    if (source.has_value())
        precursor = source->tuple();
    return Origin { OpaqueData { nonce, type, move(precursor) } };
}

Origin::Origin(Optional<String> const& scheme, Host const& host, Optional<u16> port, Optional<Host> domain)
    : m_state(Tuple {
          .scheme = scheme,
          .host = host,
          .port = move(port),
          .domain = move(domain),
      })
{
}

// https://whatpr.org/html/13110/browsers.html#concept-origin-precursor
Optional<Origin> Origin::precursor_origin() const
{
    if (!is_opaque())
        return {};
    auto const& precursor = opaque_data().precursor;
    if (!precursor.has_value())
        return {};
    return Origin { *precursor };
}

// https://html.spec.whatwg.org/multipage/origin.html#same-origin
bool Origin::is_same_origin(Origin const& other) const
{
    // 1. If A and B are the same opaque origin, then return true.
    if (is_opaque() && other.is_opaque())
        return opaque_data().nonce == other.opaque_data().nonce;

    // 2. If A and B are both tuple origins, their schemes and ports are identical, and their hosts are equal, then
    //    return true.
    if (!is_opaque() && !other.is_opaque()
        && scheme() == other.scheme()
        && host() == other.host()
        && port() == other.port()) {
        return true;
    }

    // 3. Return false.
    return false;
}

// https://html.spec.whatwg.org/multipage/origin.html#same-origin-domain
bool Origin::is_same_origin_domain(Origin const& other) const
{
    // 1. If A and B are the same opaque origin, then return true.
    if (is_opaque() && other.is_opaque())
        return opaque_data().nonce == other.opaque_data().nonce;

    // 2. If A and B are both tuple origins, run these substeps:
    if (!is_opaque() && !other.is_opaque()) {
        // 1. If A and B's schemes are identical, and their domains are identical and non-null, then return true.
        if (domain().has_value()
            && domain() == other.domain()
            && scheme() == other.scheme())
            return true;

        // 2. Otherwise, if A and B are same origin and their domains are both null, return true.
        if (!domain().has_value()
            && !other.domain().has_value()
            && is_same_origin(other))
            return true;
    }

    // 3. Return false.
    return false;
}

// https://html.spec.whatwg.org/multipage/origin.html#concept-origin-effective-domain
Optional<Host> Origin::effective_domain() const
{
    // 1. If origin is an opaque origin, then return null.
    if (is_opaque())
        return {};

    // 2. If origin's domain is non-null, then return origin's domain.
    auto const& tuple = m_state.get<Tuple>();
    if (tuple.domain.has_value())
        return tuple.domain.value();

    // 3. Return origin's host.
    return tuple.host;
}

// https://html.spec.whatwg.org/multipage/browsers.html#same-site
bool Origin::is_same_site(Origin const& other) const
{
    // 1. Let siteA be the result of obtaining a site given A.
    auto site_a = Site::obtain(*this);

    // 2. Let siteB be the result of obtaining a site given B.
    auto site_b = Site::obtain(other);

    // 3. If siteA is same site with siteB, then return true.
    if (site_a.is_same_site(site_b))
        return true;

    // 4. Return false.
    return false;
}

// https://html.spec.whatwg.org/multipage/browsers.html#schemelessly-same-site
bool Origin::is_schemelessly_same_site(Origin const& other) const
{
    // 1. If A and B are the same opaque origin, then return true.
    if (is_opaque() && other.is_opaque())
        return opaque_data().nonce == other.opaque_data().nonce;

    // 2. If A and B are both tuple origins:
    if (!is_opaque() && !other.is_opaque()) {
        // 1. Let hostA be A's host, and let hostB be B's host.
        auto const& host_a = host();
        auto const& host_b = other.host();

        // 2. If hostA equals hostB and hostA's registrable domain is null, then return true.
        auto registrable_domain_a = host_a.registrable_domain();
        if (host_a == host_b && !registrable_domain_a.has_value())
            return true;

        // 3. If hostA's registrable domain equals hostB's registrable domain and is non-null, then return true.
        if (registrable_domain_a.has_value() && registrable_domain_a == host_b.registrable_domain())
            return true;
    }

    // 3. Return false.
    return false;
}

// https://html.spec.whatwg.org/multipage/origin.html#ascii-serialisation-of-an-origin
String Origin::serialize() const
{
    // 1. If origin is an opaque origin, then return "null"
    if (is_opaque())
        return "null"_string;

    // 2. Otherwise, let result be origin's scheme.
    StringBuilder result;
    result.append(scheme().value_or(String {}));

    // 3. Append "://" to result.
    result.append("://"sv);

    // 4. Append origin's host, serialized, to result.
    result.append(host().serialize());

    // 5. If origin's port is non-null, append a U+003A COLON character (:), and origin's port, serialized, to result.
    if (port().has_value()) {
        result.append(':');
        result.append(String::number(*port()));
    }

    // 6. Return result
    return result.to_string_without_validation();
}

}

namespace AK {

unsigned Traits<URL::Origin>::hash(URL::Origin const& origin)
{
    if (origin.is_opaque()) {
        auto const& nonce = origin.opaque_data().nonce;
        // Random data, so the first u32 of the nonce is as good as hashing the entire thing.
        return (static_cast<u32>(nonce[0]) << 24)
            | (static_cast<u32>(nonce[1]) << 16)
            | (static_cast<u32>(nonce[2]) << 8)
            | (static_cast<u32>(nonce[3]));
    }

    // NB: Origin equality uses same-origin semantics, which ignore the domain override.
    unsigned hash = origin.scheme().value_or(String {}).hash();

    if (origin.port().has_value())
        hash = pair_int_hash(hash, *origin.port());

    hash = pair_int_hash(hash, origin.host().serialize().hash());

    return hash;
}

} // namespace AK
