/*
 * Copyright (c) 2018-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/String.h>
#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <LibWeb/Bindings/PlatformObject.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/CSS/CSSRule.h>
#include <LibWeb/CSS/StyleProperty.h>
#include <LibWeb/CSS/StyleValues/StyleValue.h>
#include <LibWeb/DOM/AbstractElement.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

namespace Web::CSS {

// https://drafts.csswg.org/cssom/#css-declaration-blocks
class CSSStyleDeclaration
    : public Bindings::GCAllocatedWrappable {
    WEB_NON_IDL_WRAPPABLE(CSSStyleDeclaration, Bindings::GCAllocatedWrappable);
    GC_DECLARE_ALLOCATOR(CSSStyleDeclaration);

public:
    virtual ~CSSStyleDeclaration() = default;

    virtual Utf16String serialized() const = 0;

    // https://drafts.csswg.org/cssom/#cssstyledeclaration-computed-flag
    [[nodiscard]] bool is_computed() const { return m_computed; }

    // https://drafts.csswg.org/cssom/#cssstyledeclaration-parent-css-rule
    GC::Ptr<CSSRule> parent_rule() const { return m_parent_rule; }
    void set_parent_rule(GC::Ptr<CSSRule> parent) { m_parent_rule = parent; }

    // https://drafts.csswg.org/cssom/#cssstyledeclaration-owner-node
    Optional<DOM::AbstractElement> owner_node() const
    {
        if (!m_owner_element)
            return {};
        if (m_owner_pseudo_element.has_value()) {
            if (auto element = view_transition_tree_element())
                return DOM::AbstractElement { *element };
        }
        return DOM::AbstractElement { m_owner_element.as_nonnull(), m_owner_pseudo_element, owner_name_argument() };
    }
    void set_owner_node(Optional<DOM::AbstractElement>);

    // https://drafts.csswg.org/cssom/#cssstyledeclaration-updating-flag
    [[nodiscard]] bool is_updating() const { return m_updating; }
    void set_is_updating(bool value) { m_updating = value; }

    virtual Utf16FlyString owner_name_argument() const { return {}; }

    // The object of an interface implemented in Rust that owns this declaration block, whose wrappers are this block's.
    void set_owner(Bindings::InterfaceName, Bindings::RustInterfaceCell&);
    Bindings::RustInterfaceCell& ensure_owner();

    void prepare_to_update_style_attribute();

protected:
    enum class Computed : u8 {
        No,
        Yes,
    };
    explicit CSSStyleDeclaration(Computed);

    // The element of a view transition tree that stands for the owner node, while the tree holds one.
    GC::Ptr<DOM::Element> view_transition_tree_element() const;

    virtual void visit_edges(GC::Cell::Visitor&) override;

    // Creates the object that owns this block, for a block whose owner is created on first use.
    virtual void create_owner() { VERIFY_NOT_REACHED(); }

    void update_style_attribute();

private:
    virtual bool is_owned_by_rust_interface_object() const override { return true; }
    virtual Bindings::RustInterfaceCell* rust_interface_owner(Bindings::InterfaceName&) override;

    // NB: The flags come first, so that they fill the padding at the end of the wrappable's fields.

    // https://drafts.csswg.org/cssom/#cssstyledeclaration-computed-flag
    bool m_computed { false };

    // https://drafts.csswg.org/cssom/#cssstyledeclaration-updating-flag
    bool m_updating { false };

    // https://drafts.csswg.org/cssom/#cssstyledeclaration-parent-css-rule
    GC::Member<CSSRule> m_parent_rule;

    // https://drafts.csswg.org/cssom/#cssstyledeclaration-owner-node
    // NB: The owner node is stored as the parts of an AbstractElement, with a null element for none, which keeps the
    //     element compressed.
    GC::Member<DOM::Element> m_owner_element;
    Optional<PseudoElement> m_owner_pseudo_element;

    Bindings::InterfaceName m_rust_owner_interface_name { Bindings::InterfaceName::Unknown };
    GC::Member<Bindings::RustInterfaceCell> m_rust_owner;
};

}
