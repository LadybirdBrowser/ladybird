/*
 * Copyright (c) 2020-2021, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <LibCompositing/Types.h>
#include <LibGC/RootVector.h>
#include <LibWeb/CSS/Sizing.h>
#include <LibWeb/Export.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWebCommon/HTML/InitialInsertion.h>
#include <LibWebCommon/HTML/ReplicatedNavigableState.h>

namespace Web::HTML {

// NB: libweb_rust keeps the state of a navigable container, see Rust/src/html/navigable_container.rs.
class WEB_API NavigableContainer : public HTMLElement {
    WEB_NON_IDL_WRAPPABLE(NavigableContainer, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

public:
    static GC::RootVector<GC::Ref<NavigableContainer>> all_instances();

    // https://html.spec.whatwg.org/multipage/document-sequences.html#content-navigable
    GC::Ptr<Navigable> content_navigable();
    GC::Ptr<Navigable const> content_navigable() const;

    DOM::Document const* content_document_without_origin_check() const;

    // https://html.spec.whatwg.org/multipage/document-sequences.html#create-a-new-child-navigable
    void create_new_child_navigable();

    void destroy_the_child_navigable();
    static void continue_destroying_the_child_navigable(Navigable&);

    void swap_content_navigable_to_remote(Badge<Page>, ReplicatedNavigableState);
    void swap_content_navigable_to_local(Badge<Page>, LocalNavigable&);

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#completely-finish-loading
    void content_navigable_completely_finished_loading();

    // All elements that extend NavigableContainer "potentially delay the load event".
    // (embed, frame, iframe, and object)
    // https://html.spec.whatwg.org/multipage/iframe-embed-object.html#potentially-delays-the-load-event
    bool currently_delays_the_load_event() const;

    ReplicatedContainerState replicated_container_state();
    bool suppresses_viewport_scrolling() const;

    // https://w3c.github.io/webappsec-permissions-policy/#algo-process-policy-attributes
    PermissionsPolicy::PolicyDirective process_permissions_policy_attributes() const;

    // https://w3c.github.io/webappsec-permissions-policy/#algo-create-for-navigable
    static PermissionsPolicy::PermissionsPolicy create_a_permissions_policy(GC::Ptr<NavigableContainer const>, URL::Origin const&);

    // The UI process routes input over a navigable another process hosts by the rect of its container's content box
    // in the viewport of the local root, and tells that navigable the part of it the top-level viewport shows. Both
    // are reported whenever they change.
    void report_content_navigable_viewport_rect(Layout::BegunRead const& read);
    bool stats_displayed() const;

    // The natural size of the <svg> document element of the document that an embed or object element shows in its
    // content navigable, which that document's layout works out and hands over here. Its members are empty if that
    // document element is no <svg>, and there is none if the element shows no content navigable.
    Optional<CSS::SizeWithAspectRatio> natural_size_of_shown_content_document() const;
    void set_natural_size_of_content_document(CSS::SizeWithAspectRatio const&);

protected:
    explicit NavigableContainer(DOM::VtableProbe);
    explicit NavigableContainer(DOM::RustMadePrefix);
    virtual ~NavigableContainer() override;

    // https://html.spec.whatwg.org/multipage/iframe-embed-object.html#shared-attribute-processing-steps-for-iframe-and-frame-elements
    Optional<URL::URL> shared_attribute_processing_steps_for_iframe_and_frame(InitialInsertion initial_insertion);

    // https://html.spec.whatwg.org/multipage/iframe-embed-object.html#navigate-an-iframe-or-frame
    void navigate_an_iframe_or_frame(URL::URL url, ReferrerPolicy::ReferrerPolicy referrer_policy, Optional<Utf16String> srcdoc_string = {}, InitialInsertion = InitialInsertion::No);

    void set_potentially_delays_the_load_event(bool value);

private:
    static void finish_destroying_the_child_navigable(Navigable&);

    void set_content_navigable(GC::Ptr<Navigable>);

    void report_stats_displayed(bool);
    void report_used_color_scheme(CSS::PreferredColorScheme);
};

}
