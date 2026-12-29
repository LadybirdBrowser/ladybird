/*
 * Copyright (c) 2020-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell NavigableContainer.h, which Rust/build.rs generates, ends by including this.

#include <AK/Badge.h>
#include <AK/Optional.h>
#include <LibGC/Ptr.h>
#include <LibGC/RootVector.h>
#include <LibURL/Origin.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/CSS/SizeWithAspectRatio.h>
#include <LibWebCommon/HTML/ReplicatedNavigableState.h>
#include <LibWebCommon/PermissionsPolicy/PermissionsPolicy.h>

namespace Web::HTML {

// NB: libweb_rust keeps the state of a navigable container, see Rust/src/html/navigable_container.rs.

GC::RootVector<GC::Ref<NavigableContainer>> all_navigable_containers();

// https://html.spec.whatwg.org/multipage/document-sequences.html#content-navigable
WEB_API GC::Ptr<Navigable> content_navigable(NavigableContainer const&);

WEB_API DOM::Document const* content_document_without_origin_check(NavigableContainer const&);

WEB_API void continue_destroying_the_child_navigable(Navigable&);

void swap_content_navigable_to_remote(Badge<Page>, NavigableContainer&, ReplicatedNavigableState);
void swap_content_navigable_to_local(Badge<Page>, NavigableContainer&, LocalNavigable&);

ReplicatedContainerState replicated_container_state(NavigableContainer&);

// https://w3c.github.io/webappsec-permissions-policy/#algo-create-for-navigable
PermissionsPolicy::PermissionsPolicy create_a_permissions_policy(GC::Ptr<NavigableContainer const>, URL::Origin const&);

// The Hub process routes input over a navigable another process hosts by the rect of its container's content box
// in the viewport of the local root, and tells that navigable the part of it the top-level viewport shows. Both
// are reported whenever they change.
void report_content_navigable_viewport_rect(NavigableContainer&, Layout::BegunRead const&);

// The natural size of the <svg> document element of the document that an embed or object element shows in its
// content navigable, which that document's layout works out and hands over here. Its members are empty if that
// document element is no <svg>, and there is none if the element shows no content navigable.
Optional<CSS::SizeWithAspectRatio> natural_size_of_shown_content_document(NavigableContainer const&);
// Where the viewport of the content navigable lies in the document of the element, whose box is given. It covers the
// content box, but for an embed or object element whose object-fit fits an <svg> document into that.
CSSPixelRect content_navigable_viewport_rect(NavigableContainer const&, Layout::Node const&);
void set_natural_size_of_content_document(NavigableContainer&, CSS::SizeWithAspectRatio const&);

}
