/*
 * Copyright (c) 2018-2021, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16View.h>
#include <LibWeb/HTML/CORSSettingAttribute.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/HTMLOrSVGScriptElement.h>
#include <LibWeb/TrustedTypes/TrustedScript.h>
#include <LibWeb/TrustedTypes/TrustedScriptURL.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>

namespace Web::HTML {

class HTMLScriptElement final
    : public HTMLElement
    , public HTMLOrSVGScriptElement {
    WEB_WRAPPABLE(HTMLScriptElement, HTMLElement);

public:
    virtual ~HTMLScriptElement() override;

    GC::Ref<DOM::DOMTokenList> blocking();

    virtual void children_changed(ChildrenChangedMetadata const&) override;
    virtual void post_connection() override;

    // https://html.spec.whatwg.org/multipage/scripting.html#dom-script-supports
    static bool supports(Utf16String const& type)
    {
        return type.is_one_of("classic"sv, "module"sv, "importmap"sv);
    }

    virtual WebIDL::ExceptionOr<void> cloned(Node&, bool) const override;

protected:
    // https://html.spec.whatwg.org/multipage/urls-and-fetching.html#implicitly-potentially-render-blocking
    virtual bool is_implicitly_potentially_render_blocking() const override;

private:
    explicit HTMLScriptElement(DOM::RustMadePrefix);

    GC::Ptr<DOM::DOMTokenList> m_blocking;

    virtual void visit_edges(Cell::Visitor&) override;
    virtual void adopted_from(DOM::Document&) override;

    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;

    // ^HTMLOrSVGScriptElement
    virtual DOM::Element& as_element() override { return *this; }
    virtual DOM::Element const& as_element() const override { return *this; }
    virtual bool has_source_attribute() const override;
    virtual Utf16String source_attribute_value() override;
    virtual Optional<Utf16String> language_attribute_value() const override;
    virtual Optional<Utf16String> charset_attribute_value() const override;
    virtual Optional<Utf16String> event_attribute_value() const override;
    virtual Optional<Utf16String> for_attribute_value() const override;
    virtual bool has_defer_attribute() const override;
    virtual bool has_nomodule_attribute() const override;
    virtual ScriptElementFetchAttributes fetch_attributes() const override;

    // https://html.spec.whatwg.org/multipage/scripting.html#attr-script-crossorigin
    CORSSettingAttribute m_crossorigin { CORSSettingAttribute::NoCORS };

    // https://html.spec.whatwg.org/multipage/scripting.html#attr-script-referrerpolicy
    ReferrerPolicy::ReferrerPolicy m_referrer_policy { ReferrerPolicy::ReferrerPolicy::EmptyString };
};

}
