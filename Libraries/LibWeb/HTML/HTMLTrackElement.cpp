/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2025, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibURL/Parser.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/HTMLTrackElement.h>
#include <LibWeb/HTML/PotentialCORSRequest.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/TextTrack.h>
#include <LibWeb/HTML/TextTrackList.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/Statuses.h>

namespace Web::HTML {

// NB: The track element is not to grow.
#if defined(AK_OS_LINUX)
static_assert(sizeof(HTMLTrackElement) == 344);
#endif

// The attributes of the element that its text track follows.
enum class TrackElementAttribute : u8 {
    Kind,
    Label,
    Srclang,
    Src,
    Id,
};

enum class TrackElementEvent : u8 {
    Load,
    Error,
};

extern "C" {
// Defined in Bindings/Rust/src/html/text_track.rs.
void web_rust_html_track_element_attribute_changed(JSVM*, void* track, TrackElementAttribute, FlatPtr value);
void web_rust_html_track_element_inserted(JSVM*, void* track, void* parent_text_tracks);
void web_rust_html_track_element_parent_changed(JSVM*, void* track, void* old_text_tracks, void* new_text_tracks);
void web_rust_html_track_element_process_response(JSVM*, void* track, u64 src_generation, bool succeeded, u8 const* body, size_t length);

// Declared in Bindings/Rust/src/html/text_track.rs.
bool web_html_track_element_parent_is_media_element(HTMLTrackElement&);
void web_html_track_element_fetch(HTMLTrackElement&, FlatPtr url, u64 src_generation);
bool web_html_track_element_has_fetch_controller(HTMLTrackElement&);
void web_html_track_element_abort_fetch(HTMLTrackElement&);
void web_html_track_element_queue_task(HTMLTrackElement&, u8 task_source, GC::Cell*, void (*steps)(JSVM*, void*));
void web_html_track_element_fire_event(HTMLTrackElement&, TrackElementEvent);
}

static JSVM* vm_abi()
{
    return JS::HostABI::vm_to_abi(JS::VM::the());
}

HTMLTrackElement::HTMLTrackElement(DOM::RustMadePrefix prefix)
    : HTMLElement(prefix)
{
}

HTMLTrackElement::~HTMLTrackElement() = default;

void HTMLTrackElement::initialize_element()
{
    m_track = TextTrack::create(this);
}

void HTMLTrackElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_track);
    visitor.visit(m_fetch_algorithms);
    visitor.visit(m_fetch_controller);
}

void HTMLTrackElement::attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(name, old_value, value, namespace_);

    // https://html.spec.whatwg.org/multipage/media.html#sourcing-out-of-band-text-tracks
    auto attribute_changed = [&](TrackElementAttribute attribute) {
        web_rust_html_track_element_attribute_changed(vm_abi(), m_track.ptr(), attribute, value.has_value() ? value->raw_identity() : 0);
    };
    if (name.equals_ignoring_ascii_case(HTML::AttributeNames::kind))
        attribute_changed(TrackElementAttribute::Kind);
    else if (name.equals_ignoring_ascii_case(HTML::AttributeNames::label))
        attribute_changed(TrackElementAttribute::Label);
    else if (name.equals_ignoring_ascii_case(HTML::AttributeNames::srclang))
        attribute_changed(TrackElementAttribute::Srclang);
    else if (name.equals_ignoring_ascii_case(HTML::AttributeNames::src))
        attribute_changed(TrackElementAttribute::Src);
    else if (name.equals_ignoring_ascii_case(HTML::AttributeNames::id))
        attribute_changed(TrackElementAttribute::Id);
}

static void* text_tracks_of_media_element(DOM::Node* node)
{
    if (auto* media_element = as_if<HTMLMediaElement>(node))
        return media_element->text_tracks().ptr();
    return nullptr;
}

void HTMLTrackElement::inserted()
{
    HTMLElement::inserted();
    web_rust_html_track_element_inserted(vm_abi(), m_track.ptr(), text_tracks_of_media_element(parent()));
}

void HTMLTrackElement::removed_from(IsSubtreeRoot is_subtree_root, Node* old_ancestor, Node& old_root)
{
    Base::removed_from(is_subtree_root, old_ancestor, old_root);

    if (is_subtree_root == IsSubtreeRoot::Yes)
        parent_changed(old_ancestor);
}

void HTMLTrackElement::moved_from(IsSubtreeRoot is_subtree_root, GC::Ptr<Node> old_ancestor)
{
    Base::moved_from(is_subtree_root, old_ancestor);

    if (is_subtree_root == IsSubtreeRoot::Yes)
        parent_changed(old_ancestor);
}

// https://html.spec.whatwg.org/multipage/media.html#sourcing-out-of-band-text-tracks
void HTMLTrackElement::parent_changed(GC::Ptr<Node> old_parent)
{
    web_rust_html_track_element_parent_changed(vm_abi(), m_track.ptr(), text_tracks_of_media_element(old_parent.ptr()), text_tracks_of_media_element(parent()));
}

// https://html.spec.whatwg.org/multipage/media.html#dom-track-readystate
WebIDL::UnsignedShort HTMLTrackElement::ready_state()
{
    // The readyState attribute must return the numeric value corresponding to the text track readiness state of the
    // track element's text track, as defined by the following list:
    // NONE (numeric value 0)
    //    The text track not loaded state.
    // LOADING (numeric value 1)
    //    The text track loading state.
    // LOADED (numeric value 2)
    //    The text track loaded state.
    // ERROR (numeric value 3)
    //    The text track failed to load state.
    return to_underlying(m_track->readiness_state());
}

// https://html.spec.whatwg.org/multipage/media.html#start-the-track-processing-model
void HTMLTrackElement::fetch_the_track_url(Utf16String const& url, u64 src_generation)
{
    auto& realm = HTML::relevant_realm(*this);

    // 8. ⌛ If the track element's parent is a media element, then let corsAttributeState be the state of the
    //    parent media element's crossorigin content attribute. Otherwise, let corsAttributeState be No CORS.
    auto cors_attribute_state = CORSSettingAttribute::NoCORS;
    if (is<HTMLMediaElement>(parent())) {
        cors_attribute_state = as<HTMLMediaElement>(parent())->crossorigin();
    }

    // 1. Let request be the result of creating a potential-CORS request given URL, "track", and corsAttributeState,
    // and with the same-origin fallback flag set.
    auto parsed_url = URL::Parser::basic_parse(url.utf16_view());
    VERIFY(parsed_url.has_value());
    auto request = create_potential_CORS_request(parsed_url.release_value(), Fetch::Infrastructure::Request::Destination::Track, cors_attribute_state, SameOriginFallbackFlag::Yes);

    // 2. Set request's client to the track element's node document's relevant settings object.
    request->set_client(document().relevant_settings_object().address());

    // 3. Set request's initiator type to "track".
    request->set_initiator_type(Fetch::Infrastructure::Request::InitiatorType::Track);

    Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::ConsumeForCallback };
    fetch_algorithms_input.process_response_consume_body = GC::create_function(GC::Heap::the(), GC::captures(*this, src_generation), [](auto& self, auto& src_generation, GC::Ref<Fetch::Infrastructure::ResponseView> response, Fetch::Infrastructure::FetchAlgorithms::BodyBytes body_bytes) {
        auto failed = !response->url().has_value() || body_bytes.template has<Empty>() || body_bytes.template has<Fetch::Infrastructure::FetchAlgorithms::ConsumeBodyFailureTag>() || !Fetch::Infrastructure::is_ok_status(response->status()) || response->is_network_error();
        ReadonlyBytes body = failed ? ReadonlyBytes {} : body_bytes.template get<Core::ImmutableBytes>().bytes();
        web_rust_html_track_element_process_response(vm_abi(), self.m_track.ptr(), src_generation, !failed, body.data(), body.size());
    });

    // 4. Fetch request.
    m_fetch_algorithms = Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input));
    m_fetch_controller = Fetch::Fetching::fetch(realm, request, *m_fetch_algorithms);
}

void HTMLTrackElement::abort_the_fetch()
{
    m_fetch_controller->abort(HTML::relevant_realm(*this), {});
}

bool web_html_track_element_parent_is_media_element(HTMLTrackElement& element)
{
    return is<HTMLMediaElement>(element.parent_element().ptr());
}

void web_html_track_element_fetch(HTMLTrackElement& element, FlatPtr url, u64 src_generation)
{
    element.fetch_the_track_url(Utf16String::from_raw(url), src_generation);
}

bool web_html_track_element_has_fetch_controller(HTMLTrackElement& element)
{
    return element.has_fetch_controller();
}

void web_html_track_element_abort_fetch(HTMLTrackElement& element)
{
    element.abort_the_fetch();
}

void web_html_track_element_queue_task(HTMLTrackElement& element, u8 task_source, GC::Cell* cell, void (*steps)(JSVM*, void*))
{
    element.queue_an_element_task(static_cast<Task::Source>(task_source), GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *cell }, steps), [](auto& cell, auto& steps) {
        steps(vm_abi(), cell.ptr());
    }));
}

void web_html_track_element_fire_event(HTMLTrackElement& element, TrackElementEvent event)
{
    auto const& name = event == TrackElementEvent::Load ? HTML::EventNames::load : HTML::EventNames::error;
    element.dispatch_event(DOM::Event::create(name, HighResolutionTime::current_high_resolution_time(HTML::relevant_global_object(element))));
}

}
