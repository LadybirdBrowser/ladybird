/*
 * Copyright (c) 2018-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/OwnPtr.h>
#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <LibGC/Weak.h>
#include <LibWeb/CSS/CSSStyleDeclaration.h>
#include <LibWeb/CSS/RustDeclarationBlock.h>
#include <LibWeb/Export.h>

namespace Web::CSS {

// https://drafts.csswg.org/cssom/#cssstyleproperties
class WEB_API CSSStyleProperties
    : public CSSStyleDeclaration {
    WEB_NON_IDL_WRAPPABLE(CSSStyleProperties, CSSStyleDeclaration);
    GC_DECLARE_ALLOCATOR(CSSStyleProperties);

public:
    [[nodiscard]] static GC::Ref<CSSStyleProperties> create(Vector<StyleProperty>, OrderedHashMap<Utf16FlyString, StyleProperty> custom_properties);
    [[nodiscard]] static GC::Ref<CSSStyleProperties> create(RustDeclarationBlock);

    [[nodiscard]] static GC::Ref<CSSStyleProperties> create_resolved_style(Optional<DOM::AbstractElement>);
    [[nodiscard]] static GC::Ref<CSSStyleProperties> create_element_inline_style(DOM::AbstractElement);
    [[nodiscard]] static GC::Ref<CSSStyleProperties> create_element_inline_style(DOM::AbstractElement, RustDeclarationBlock);

    virtual ~CSSStyleProperties() override;

    virtual size_t length() const override;
    virtual Utf16String item(size_t index) const override;

    Optional<StyleProperty> get_property(PropertyID) const;

    [[nodiscard]] static Optional<RefPtr<StyleValue const>> resolved_value_read_from_computed_style(DOM::AbstractElement, PropertyID);
    Optional<StyleProperty const&> custom_property(Utf16FlyString const& custom_property_name) const;

    WebIDL::ExceptionOr<void> set_property(PropertyID, Utf16View css_text, Utf16View priority = u""sv);
    WebIDL::ExceptionOr<Utf16String> remove_property(PropertyID);

    virtual WebIDL::ExceptionOr<void> set_property(Utf16FlyString const& property_name, Utf16View css_text, Utf16View priority) override;
    virtual WebIDL::ExceptionOr<Utf16String> remove_property(Utf16FlyString const& property_name) override;

    virtual Utf16String get_property_value(Utf16FlyString const& property_name) const override;

    // The steps of getPropertyValue() and of setProperty() with no priority, for a property that is not a custom one,
    // as its accessors of the interface run them.
    Utf16String get_property_value(PropertyID) const;
    WebIDL::ExceptionOr<void> set_property_value(PropertyID, Utf16View css_text);
    virtual Utf16String get_property_priority(Utf16FlyString const& property_name) const override;

    Vector<StyleProperty> const& properties() const { return m_declarations.properties(); }
    OrderedHashMap<Utf16FlyString, StyleProperty> const& custom_properties() const { return m_declarations.custom_properties(); }
    RustDeclarationBlock const& declaration_block() const { return m_declarations; }
    u64 identity() const { return m_declarations.identity(); }
    u64 revision() const { return m_declarations.revision(); }

    virtual Utf16FlyString owner_highlight_name() const override { return m_owner_highlight_name; }

    virtual bool has_property(PropertyNameAndID const&) const override;
    bool has_property(PropertyID) const;

    virtual RefPtr<StyleValue const> get_property_style_value(PropertyNameAndID const&) const override;
    RefPtr<StyleValue const> get_property_style_value(PropertyID) const;
    virtual WebIDL::ExceptionOr<void> set_property_style_value(PropertyNameAndID const&, NonnullRefPtr<StyleValue const>) override;

    virtual Utf16String serialized() const final override;
    virtual WebIDL::ExceptionOr<void> set_css_text(Utf16View) override;

    void set_computed_properties(OrderedHashMap<PropertyNameAndID, NonnullRefPtr<StyleValue const>> const&);
    void set_declarations_from_text(Utf16View);
    // Takes `source`'s declarations as they are, sharing them until either side changes.
    void set_declarations_from(CSSStyleProperties const& source);

    bool has_valid_cached_transient_pseudo_style(DOM::AbstractElement) const;

protected:
    CSSStyleProperties(Computed, Readonly, RustDeclarationBlock, Optional<DOM::AbstractElement>);

    virtual void create_owner() override;

private:
    virtual size_t external_memory_size() const override;

    RefPtr<StyleValue const> style_value_for_computed_property(Layout::NodeWithStyle const&, PropertyID) const;
    Optional<Utf16String> serialized_computed_value_from_stored_handle(PropertyID) const;
    Optional<StyleProperty> get_property_internal(PropertyNameAndID const&) const;
    Optional<StyleProperty> get_direct_property(PropertyNameAndID const&) const;
    WebIDL::ExceptionOr<void> set_property_internal(PropertyNameAndID const&, Utf16View css_text, Utf16View priority);
    WebIDL::ExceptionOr<void> set_supported_property(PropertyNameAndID const&, Utf16View css_text, Utf16View priority);
    Utf16String get_supported_property_value(PropertyNameAndID const&) const;
    WebIDL::ExceptionOr<Utf16String> remove_property_internal(Optional<PropertyNameAndID> const&);

    void invalidate_owners();

    Vector<Utf16FlyString> const& computed_custom_property_names() const;

    RustDeclarationBlock m_declarations;
    Utf16FlyString m_owner_highlight_name;
    mutable Vector<Utf16FlyString> m_cached_computed_custom_property_names;
    mutable GC::Weak<DOM::Document> m_cached_computed_custom_property_document;
    mutable RefPtr<CustomPropertyData const> m_cached_computed_custom_property_data;
    mutable u64 m_cached_custom_property_registration_generation { 0 };
    mutable RefPtr<ComputedValues const> m_cached_transient_pseudo_style;
    mutable u64 m_cached_transient_pseudo_originating_record { 0 };
    mutable u64 m_cached_transient_pseudo_style_generation { 0 };
    mutable bool m_has_cached_transient_pseudo_style { false };
};

}
