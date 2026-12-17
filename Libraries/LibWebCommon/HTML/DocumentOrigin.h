/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/RefCounted.h>
#include <LibURL/Origin.h>
#include <LibWebCommon/HTML/CrossProcessId.h>

namespace Web::HTML {

// https://dom.spec.whatwg.org/#concept-document-origin
// Documents that inherit an origin share its mutable domain. The first document's ID identifies that origin across IPC.
class DocumentOrigin final : public RefCounted<DocumentOrigin> {
public:
    static NonnullRefPtr<DocumentOrigin> create(URL::Origin origin, CrossProcessId id = {})
    {
        return adopt_ref(*new DocumentOrigin(move(origin), id));
    }

    URL::Origin const& value() const { return m_value; }
    CrossProcessId id() const { return m_id; }
    void set_domain(URL::Host domain)
    {
        m_value = URL::Origin { m_value.scheme(), m_value.host(), m_value.port(), move(domain) };
    }

private:
    DocumentOrigin(URL::Origin origin, CrossProcessId id)
        : m_value(move(origin))
        , m_id(id)
    {
    }

    URL::Origin m_value;
    CrossProcessId m_id;
};

}
