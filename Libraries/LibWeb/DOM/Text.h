/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/CSS/StyleEngineIdentifiers.h>
#include <LibWeb/DOM/CharacterData.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::DOM {

// NB: libweb_rust defines, allocates and destroys every Text node, see Rust/src/dom/node_objects.rs.
class WEB_API Text : public CharacterData {
    WEB_WRAPPABLE(Text, CharacterData);

public:
    [[nodiscard]] static GC::Ref<Text> create(Document&, Utf16String data);

    bool is_password_input() const { return m_core.flags & RustFFI::NODE_IS_PASSWORD_INPUT_TEXT; }

    Optional<Element::Directionality> directionality() const;

    // The text node's StyleEngine identity, or 0 while it is disconnected.
    void set_style_node_id(CSS::StyleNodeID);

protected:
    friend struct RustNodeObjectHooks;

    explicit Text(VtableProbe);
    virtual ~Text() override = default;
};

}
