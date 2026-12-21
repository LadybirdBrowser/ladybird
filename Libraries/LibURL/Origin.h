/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <LibURL/Forward.h>
#include <LibURL/Host.h>

namespace URL {

// https://html.spec.whatwg.org/multipage/browsers.html#concept-origin
class Origin {
public:
    // https://html.spec.whatwg.org/multipage/browsers.html#concept-origin-tuple
    struct Tuple {
        Optional<String> scheme;
        Host host;
        Optional<u16> port;
        Optional<Host> domain;
    };

    struct OpaqueData {
        enum class Type : u8 {
            Standard,
            File,
            SandboxedFile,
        };
        using Nonce = Array<u8, 16>;

        Nonce nonce;
        Type type;

        // https://whatpr.org/html/13110/browsers.html#concept-origin-precursor
        Optional<Tuple> precursor {};
    };

    explicit Origin(OpaqueData opaque_data)
        : m_state(move(opaque_data))
    {
    }

    explicit Origin(Tuple tuple)
        : m_state(move(tuple))
    {
    }

    static Origin create_opaque(OpaqueData::Type = OpaqueData::Type::Standard);

    // https://whatpr.org/html/13110/browsers.html#create-an-opaque-origin
    // NB: The nonce is generated unless one is given.
    static Origin create_an_opaque_origin(Optional<Origin> const& source, OpaqueData::Type = OpaqueData::Type::Standard, Optional<OpaqueData::Nonce> nonce = {});

    Origin(Optional<String> const& scheme, Host const&, Optional<u16> port, Optional<Host> domain = {});

    // https://html.spec.whatwg.org/multipage/origin.html#concept-origin-opaque
    bool is_opaque() const { return m_state.has<OpaqueData>(); }

    Optional<String> const& scheme() const { return m_state.get<Tuple>().scheme; }
    Host const& host() const { return m_state.get<Tuple>().host; }
    Optional<u16> port() const { return m_state.get<Tuple>().port; }
    Optional<Host> domain() const { return m_state.get<Tuple>().domain; }

    OpaqueData const& opaque_data() const { return m_state.get<OpaqueData>(); }
    Tuple const& tuple() const { return m_state.get<Tuple>(); }

    // https://whatpr.org/html/13110/browsers.html#concept-origin-precursor
    Optional<Origin> precursor_origin() const;

    // https://html.spec.whatwg.org/multipage/origin.html#same-origin
    bool is_same_origin(Origin const& other) const;

    // https://html.spec.whatwg.org/multipage/origin.html#same-origin-domain
    bool is_same_origin_domain(Origin const& other) const;

    // https://html.spec.whatwg.org/multipage/browsers.html#same-site
    bool is_same_site(Origin const&) const;

    // https://html.spec.whatwg.org/multipage/browsers.html#schemelessly-same-site
    bool is_schemelessly_same_site(Origin const&) const;

    // https://html.spec.whatwg.org/multipage/origin.html#ascii-serialisation-of-an-origin
    String serialize() const;

    // https://html.spec.whatwg.org/multipage/origin.html#concept-origin-effective-domain
    Optional<Host> effective_domain() const;

    bool operator==(Origin const& other) const { return is_same_origin(other); }

    bool is_opaque_file_origin() const { return is_opaque() && opaque_data().type == OpaqueData::Type::File; }

    bool is_file_origin() const
    {
        if (!is_opaque())
            return scheme() == "file"sv;
        return opaque_data().type == OpaqueData::Type::File || opaque_data().type == OpaqueData::Type::SandboxedFile;
    }

private:
    Variant<Tuple, OpaqueData> m_state;
};

}

namespace AK {

template<>
struct Traits<URL::Origin> : public DefaultTraits<URL::Origin> {
    static unsigned hash(URL::Origin const& origin);
};

} // namespace AK
