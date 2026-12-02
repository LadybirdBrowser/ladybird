/*
 * Copyright (c) 2021, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/Array.h>
#include <LibJS/Runtime/NativeFunction.h>
#include <LibJS/Runtime/VM.h>
#include <LibJS/Runtime/ValueInlines.h>
#include <LibWeb/CSS/Length.h>
#include <LibWeb/CSS/PercentageOr.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/IntersectionObserver/IntersectionObserver.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Layout/Viewport.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/ValueParserRustFFI.h>
#include <LibWeb/WebIDL/CallbackType.h>

// The C++ side of the Rust implementation of IntersectionObserver, in Bindings/Rust/src/intersection_observer: what the
// observers that a document creates for itself are asked, and the hooks for what the observers read from CSS, layout
// and the event loop, and for the cells that documents and elements hold for them.

namespace Web::IntersectionObserver {

// TargetGeometry in document_intersection_observers.rs.
struct TargetGeometry {
    // The DOM::Element, which the Rust caller keeps alive.
    void* target;
    ObserverRect target_rect;
    ObserverRect intersection_rect;
    double intersection_ratio;
    bool skipped;
    bool computed;
    bool intersects;
    size_t observation_index;
};

extern "C" {
// Defined in Bindings/Rust/src/intersection_observer.
void* web_intersection_observer_create_internal(JSVM*, void* document, void* callback, size_t root_margin, size_t scroll_margin);
void web_intersection_observer_observe(JSVM*, void* observer, void* target);
void web_intersection_observer_unobserve(void* observer, void* target);
bool web_intersection_observer_target_is_intersecting(void* observer, void* target);
DOM::Element* web_intersection_observer_entry_of_wrapper(JS::Object*, bool* is_intersecting);

// Called by Bindings/Rust/src/intersection_observer.
bool web_intersection_observer_parse_a_margin(size_t margin_string, Margin* margins);
size_t web_intersection_observer_serialize_margins(Margin const* margins);
DOM::Document* web_intersection_observer_implicit_root_document(DOM::Document* associated_document);
void web_intersection_observer_did_observe(DOM::Document* document, DOM::Element* target);
JS::Object* web_intersection_observer_document_global_object(DOM::Document*);
bool web_intersection_observer_compute_geometry(ObserverView const*, MonotonicTime const* visual_animation_sample_time, TargetGeometry*, size_t target_count, ObserverRect* root_bounds);
GC::ForeignCell* web_dom_document_intersection_observers(DOM::Document*);
void web_dom_document_set_intersection_observers(DOM::Document*, GC::ForeignCell*);
GC::ForeignCell* web_dom_element_intersection_observer_registrations(DOM::Element*);
void web_dom_element_set_intersection_observer_registrations(DOM::Element*, GC::ForeignCell*);
}

static JSVM* vm_to_abi()
{
    return JS::HostABI::vm_to_abi(JS::VM::the());
}

GC::Ref<IntersectionObserver> IntersectionObserver::create_internal(DOM::Document& document, GC::Ref<WebIDL::CallbackType> callback, Utf16String root_margin, Utf16String scroll_margin)
{
    auto* observer = web_intersection_observer_create_internal(vm_to_abi(), static_cast<GC::Cell*>(&document), callback.ptr(), move(root_margin).into_raw(), move(scroll_margin).into_raw());
    return GC::Ref { *static_cast<IntersectionObserver*>(observer) };
}

void IntersectionObserver::observe(DOM::Element& target)
{
    web_intersection_observer_observe(vm_to_abi(), this, static_cast<GC::Cell*>(&target));
}

void IntersectionObserver::unobserve(DOM::Element& target)
{
    web_intersection_observer_unobserve(this, static_cast<GC::Cell*>(&target));
}

bool IntersectionObserver::target_is_intersecting(DOM::Element& target) const
{
    return web_intersection_observer_target_is_intersecting(const_cast<IntersectionObserver*>(this), static_cast<GC::Cell*>(&target));
}

GC::Ref<WebIDL::CallbackType> create_lazy_load_intersection_observer_callback(DOM::Document& document)
{
    auto& realm = document.relevant_settings_object().realm();
    auto callback = JS::NativeFunction::create(realm, Utf16FlyString {}, GC::create_function(GC::Heap::the(), GC::captures(document), [](DOM::Document& document, JS::VM& vm) -> JS::ThrowCompletionOr<JS::Value> {
        auto& entries = as<JS::Array>(vm.argument(0).as_object());
        auto entries_length = MUST(MUST(entries.get(vm.names.length)).to_length(vm));

        for (size_t i = 0; i < entries_length; ++i) {
            auto property_key = JS::PropertyKey { i };
            auto& entry_object = entries.get_without_side_effects(property_key).as_object();
            bool is_intersecting = false;
            auto* target = web_intersection_observer_entry_of_wrapper(&entry_object, &is_intersecting);
            VERIFY(target);
            document.process_lazy_load_intersection_observer_entry(*target, is_intersecting);
        }
        return JS::js_undefined();
    }));

    return GC::Heap::the().allocate<WebIDL::CallbackType>(callback, realm);
}

static CSS::LengthPercentage length_percentage_from_margin(Margin const& margin)
{
    if (margin.is_percentage)
        return CSS::Percentage(margin.value);
    return CSS::Length(margin.value, static_cast<CSS::LengthUnit>(margin.unit));
}

static Margin margin_from_length_percentage(CSS::LengthPercentage const& value)
{
    if (value.is_percentage())
        return { .value = value.percentage().value(), .unit = 0, .is_percentage = true };
    auto const& length = value.length();
    return { .value = length.raw_value(), .unit = to_underlying(length.unit()), .is_percentage = false };
}

// https://w3c.github.io/IntersectionObserver/#parse-a-margin
static Optional<Vector<CSS::LengthPercentage>> parse_a_margin(Utf16String const& source)
{
    // 1. Parse a list of component values marginString, storing the result as tokens.
    // 2. Remove all whitespace tokens from tokens.
    // 3. If the length of tokens is greater than 4, return failure.
    // 4. If there are zero elements in tokens, set tokens to ["0px"].
    struct MarginParsingContext {
        Vector<CSS::LengthPercentage>* values;
        bool* valid;
    };

    // 5. Replace each token in tokens:
    // NOTE: In the spec, tokens miraculously changes type from a list of component values
    //       to a list of pixel lengths or percentages.
    Vector<CSS::LengthPercentage> tokens_length_percentage;
    bool valid = true;
    auto source_view = source.utf16_view();
    CSS::Parser::ValueParserFFI::FfiUtf16View ffi_source {
        .latin1 = source_view.has_latin1_storage() ? source_view.latin1_span().data() : nullptr,
        .utf16 = source_view.has_latin1_storage() ? nullptr : reinterpret_cast<u16 const*>(source_view.utf16_span().data()),
        .length = source_view.length_in_code_units(),
    };
    auto visit = [](void* context, u8 type, double value, u16 const* unit, size_t unit_length) {
        auto& state = *static_cast<MarginParsingContext*>(context);
        if (type == 1) {
            // If token is a <percentage> token, replace it with an equivalent percentage.
            state.values->append(CSS::Percentage(value));
            return;
        }
        // If token is an absolute length dimension token, replace it with a an equivalent pixel length.
        auto unit_name = Utf16View { reinterpret_cast<char16_t const*>(unit), unit_length };
        if (auto length_unit = CSS::string_to_length_unit(unit_name); length_unit.has_value()) {
            if (auto length = CSS::Length(value, length_unit.release_value()); length.is_absolute()) {
                state.values->append(length);
                return;
            }
        }
        // Otherwise, return failure.
        *state.valid = false;
    };
    MarginParsingContext context { &tokens_length_percentage, &valid };
    if (!CSS::Parser::ValueParserFFI::rust_visit_margin_components(ffi_source, &context, visit) || !valid)
        return {};
    if (tokens_length_percentage.is_empty())
        tokens_length_percentage.append(CSS::Length::make_px(0));

    // 6.
    switch (tokens_length_percentage.size()) {
    // If there is one element in tokens, append three duplicates of that element to tokens.
    case 1:
        tokens_length_percentage.append(tokens_length_percentage.first());
        tokens_length_percentage.append(tokens_length_percentage.first());
        tokens_length_percentage.append(tokens_length_percentage.first());
        break;
    // Otherwise, if there are two elements are tokens, append a duplicate of each element to tokens.
    case 2:
        tokens_length_percentage.append(tokens_length_percentage.at(0));
        tokens_length_percentage.append(tokens_length_percentage.at(1));
        break;
    // Otherwise, if there are three elements in tokens, append a duplicate of the second element to tokens.
    case 3:
        tokens_length_percentage.append(tokens_length_percentage.at(1));
        break;
    }

    // 7. Return tokens.
    return tokens_length_percentage;
}

bool web_intersection_observer_parse_a_margin(size_t margin_string, Margin* margins)
{
    auto margin = parse_a_margin(Utf16String::adopt_raw(margin_string));
    if (!margin.has_value())
        return false;
    for (size_t i = 0; i < 4; ++i)
        margins[i] = margin_from_length_percentage(margin->at(i));
    return true;
}

size_t web_intersection_observer_serialize_margins(Margin const* margins)
{
    Utf16StringBuilder builder;
    for (size_t i = 0; i < 4; ++i) {
        if (i != 0)
            builder.append_ascii(' ');
        auto serialized = length_percentage_from_margin(margins[i]).to_string(CSS::SerializationMode::ResolvedValue);
        builder.append_ascii(serialized.bytes_as_string_view());
    }
    return builder.to_string().into_raw();
}

DOM::Document* web_intersection_observer_implicit_root_document(DOM::Document* associated_document)
{
    // The implicit root is the top-level browsing context's document.
    // A window whose browsing context is gone (a removed iframe's) has no top-level browsing context either, so its own
    // document stands in.
    GC::Ptr<DOM::Document> implicit_root_document = associated_document;
    if (auto navigable = associated_document->navigable())
        implicit_root_document = navigable->local_root()->active_document();
    VERIFY(implicit_root_document);
    return implicit_root_document.ptr();
}

void web_intersection_observer_did_observe(DOM::Document* document, DOM::Element* target)
{
    target->document().flush_throttled_animation_style_update_for_node(*target);
    if (!document)
        return;
    set_rendering_pending(*document, RenderingPendingReason::NeedsRenderingUpdate, 1);
    document->page().client().request_frame();
}

JS::Object* web_intersection_observer_document_global_object(DOM::Document* document)
{
    auto window = document->window();
    if (!window)
        return nullptr;
    return &HTML::relevant_global_object(*window);
}

GC::Ptr<DOM::Node> intersection_root_node(ObserverView const& observer)
{
    if (observer.root)
        return static_cast<DOM::Node*>(observer.root);

    // The implicit root is the top-level browsing context’s document node.
    // FIXME: Where another process hosts that document, the document rooting this process's part of the tree stands
    //        in, so intersections are not clipped by the viewports of the ancestors hosted there.
    // A document that has lost its navigable stands in for itself.
    auto* document = static_cast<DOM::Document*>(observer.document);
    if (!document)
        return nullptr;
    auto navigable = document->navigable();
    if (!navigable)
        return document;
    return navigable->local_root()->active_document();
}

// https://www.w3.org/TR/intersection-observer/#intersectionobserver-root-intersection-rectangle
CSSPixelRect root_intersection_rectangle(ObserverView const& observer, DOM::Node& intersection_root, Layout::BegunRead const& read, Optional<MonotonicTime> visual_animation_sample_time)
{
    // If the IntersectionObserver is an implicit root observer,
    //    it’s treated as if the root were the top-level browsing context’s document, according to the following rule for document.
    CSSPixelRect rect;
    bool intersection_root_is_scrollable = false;

    // If the intersection root is a document,
    //    it’s the size of the document's viewport (note that this processing step can only be reached if the document is fully active).
    if (auto* document = as_if<DOM::Document>(intersection_root)) {
        // Since the spec says that this is only reach if the document is fully active, that means it must have a navigable.
        VERIFY(document->navigable());

        // NOTE: This rect is in the same layout viewport coordinate space as
        //       Element::getBoundingClientRect().
        rect = CSSPixelRect {
            CSSPixelPoint { 0, 0 },
            document->viewport_rect().size(),
        };

        // A local root another process embeds is the top-level viewport only where its embedder shows it, and a
        // margin cannot bring back what it shows none of.
        if (auto intersection = document->navigable()->viewport_intersection(); intersection.has_value()) {
            if (intersection->is_empty())
                return {};
            rect = *intersection;
        }
        intersection_root_is_scrollable = true;
    } else {
        auto& element = as<DOM::Element>(intersection_root);

        // FIXME: Otherwise, if the intersection root has a content clip,
        //          it’s the element’s content area.

        // Otherwise,
        //    it’s the result of getting the bounding box for the intersection root.
        rect = visual_animation_sample_time.has_value()
            ? element.bounding_client_rect_assuming_layout_clean(read, *visual_animation_sample_time)
            : element.bounding_client_rect_assuming_layout_clean();
        if (auto const* layout_node = element.layout_node(read); layout_node && Painting::has_committed_box(*layout_node))
            intersection_root_is_scrollable = layout_node->is_scroll_container();
    }

    // When calculating the root intersection rectangle for a same-origin-domain target, the rectangle is then
    // expanded according to the offsets in the IntersectionObserver’s [[rootMargin]] slot in a manner similar
    // to CSS’s margin property, with the four values indicating the amount the top, right, bottom, and left
    // edges, respectively, are offset by, with positive lengths indicating an outward offset. Percentages
    // are resolved relative to the width of the undilated rectangle.
    auto& document = intersection_root.document();
    auto* observer_document = static_cast<DOM::Document*>(observer.document);
    if (observer_document && document.origin().is_same_origin(observer_document->origin())) {
        auto margin = [](Margin const& value, CSSPixels reference) {
            return length_percentage_from_margin(value).to_px(reference);
        };
        auto const undilated_width = rect.width();
        CSSPixels top = margin(observer.root_margin[0], rect.height());
        CSSPixels right = margin(observer.root_margin[1], undilated_width);
        CSSPixels bottom = margin(observer.root_margin[2], rect.height());
        CSSPixels left = margin(observer.root_margin[3], undilated_width);

        // https://w3c.github.io/IntersectionObserver/#scrollmargin
        // NOTE: scrollMargin affects the clipping of target by all scrollable ancestors up to and including the
        //       intersection root. Both the scrollMargin and the rootMargin are applied to a scrollable intersection
        //       root's rectangle.
        if (intersection_root_is_scrollable) {
            top += margin(observer.scroll_margin[0], undilated_width);
            right += margin(observer.scroll_margin[1], undilated_width);
            bottom += margin(observer.scroll_margin[2], undilated_width);
            left += margin(observer.scroll_margin[3], undilated_width);
        }

        rect.inflate(top, right, bottom, left);
    }

    return rect;
}

CSSPixelRect apply_observer_scroll_margin(void const* context, CSSPixelRect clip_rect)
{
    auto const& scroll_margin = static_cast<ObserverView const*>(context)->scroll_margin;
    clip_rect.inflate(
        length_percentage_from_margin(scroll_margin[0]).to_px(clip_rect.height()),
        length_percentage_from_margin(scroll_margin[1]).to_px(clip_rect.width()),
        length_percentage_from_margin(scroll_margin[2]).to_px(clip_rect.height()),
        length_percentage_from_margin(scroll_margin[3]).to_px(clip_rect.width()));
    return clip_rect;
}

// https://www.w3.org/TR/intersection-observer/#compute-the-intersection
static Optional<CSSPixelRect> compute_intersection(Layout::BegunRead const& read, DOM::Element& target, CSSPixelRect target_rect, ObserverView const& observer, Layout::Box const* root_layout_box, CSSPixelRect const& root_bounds, MonotonicTime visual_animation_sample_time)
{
    auto& document = target.document();
    CSSPixelRect rect;
    auto intersects = Layout::RustFFI::layout_script_intersection_observer_intersection_rect(
        document.layout_node_arena().host(), Layout::Node::slot_id(target.layout_node(read)), target_rect,
        Layout::Node::slot_id(root_layout_box), root_bounds,
        Painting::viewport_mapping_with_visual_animations_sampled_at(document, visual_animation_sample_time),
        &observer, apply_observer_scroll_margin, &rect);
    if (!intersects)
        return {};
    return rect;
}

static ObserverRect to_observer_rect(CSSPixelRect const& rect)
{
    return { static_cast<double>(rect.x()), static_cast<double>(rect.y()), static_cast<double>(rect.width()), static_cast<double>(rect.height()) };
}

// https://www.w3.org/TR/intersection-observer/#run-the-update-intersection-observations-steps
// NB: Step 1 and steps 2 to 10 for each target, which read from layout. The observer's Rust implementation runs the
//     rest of the steps.
bool web_intersection_observer_compute_geometry(ObserverView const* observer, MonotonicTime const* visual_animation_sample_time_pointer, TargetGeometry* targets, size_t target_count, ObserverRect* root_bounds_out)
{
    auto const visual_animation_sample_time = *visual_animation_sample_time_pointer;
    auto root_node = intersection_root_node(*observer);
    if (!root_node)
        return false;
    // NB: The root and the targets may each be in another document than this one, and their boxes are reads of
    //     the render state of their own documents.
    Layout::ForcedReadScope root_read { root_node->document() };

    // 1. Let rootBounds be observer’s root intersection rectangle.
    if (!root_node->document().has_paint_state())
        return false;
    auto root_bounds = root_intersection_rectangle(*observer, *root_node, root_read, visual_animation_sample_time);
    *root_bounds_out = to_observer_rect(root_bounds);

    // Pre-compute per-observer values to avoid repeated work in the per-target loop.
    // An inline element root has a committed box but no Layout::Box. No containing block chain passes
    // through it, so it stops no walk.
    Layout::Box const* root_layout_box = nullptr;
    if (auto const* root_layout_node = root_node->layout_node(root_read); root_layout_node && Painting::has_committed_box(*root_layout_node))
        root_layout_box = as_if<Layout::Box>(root_layout_node);
    bool is_implicit_root = !observer->root;
    bool root_is_element = root_node->is_element();

    // The top-level viewport shows none of an implicit root whose rect is empty, whereas an empty rect would
    // still count the targets edge-adjacent to it.
    bool root_is_hidden = is_implicit_root && root_bounds.is_empty();

    for (size_t i = 0; i < target_count; ++i) {
        auto& geometry = targets[i];
        auto& target = *static_cast<DOM::Element*>(geometry.target);

        // 2. If the intersection root is not the implicit root, and target is not in the same document as the intersection root, skip to step 11.
        // 3. If the intersection root is an Element, and target is not a descendant of the intersection root in the containing block chain, skip to step 11.
        // NOTE: Check if target has a layout node is not in the spec but required to match other browsers.
        // AD-HOC: A target whose document was excluded from this rendering update has stale layout; treat it as
        //         not intersecting like other engines instead of reading its geometry.
        Layout::ForcedReadScope target_read { target.document() };
        auto const* target_layout_node = target.document().layout_is_up_to_date() ? target.layout_node(target_read) : nullptr;
        bool root_contains_target = !root_is_element;
        if (root_is_element && root_layout_box && target_layout_node) {
            for (auto const* containing_block = target_layout_node->containing_block(); containing_block; containing_block = containing_block->containing_block()) {
                if (containing_block == root_layout_box) {
                    root_contains_target = true;
                    break;
                }
            }
        }
        if (root_is_hidden || !target_layout_node || (!is_implicit_root && &target.document() != &root_node->document()) || !root_contains_target)
            continue;

        if (!target.document().has_paint_state()) {
            geometry.skipped = true;
            continue;
        }
        geometry.computed = true;

        // 4. Set targetRect to the DOMRectReadOnly obtained by getting the bounding box for target.
        auto target_rect = target.bounding_client_rect_assuming_layout_clean(target_read, visual_animation_sample_time);
        geometry.target_rect = to_observer_rect(target_rect);

        // 5. Let intersectionRect be the result of running the compute the intersection algorithm on target and
        //    observer’s intersection root.
        CSSPixelRect intersection_rect { 0, 0, 0, 0 };
        auto maybe_intersection_rect = compute_intersection(target_read, target, target_rect, *observer, root_layout_box, root_bounds, visual_animation_sample_time);
        if (maybe_intersection_rect.has_value())
            intersection_rect = *maybe_intersection_rect;
        geometry.intersection_rect = to_observer_rect(intersection_rect);

        // 6. Let targetArea be targetRect’s area.
        auto target_area = target_rect.width() * target_rect.height();

        // 7. Let intersectionArea be intersectionRect’s area.
        auto intersection_area = intersection_rect.size().area();

        // 8. Let isIntersecting be true if targetRect and rootBounds intersect or are edge-adjacent, even if the
        //    intersection has zero area (because rootBounds or targetRect have zero area).
        // AD-HOC: By that step, a target that its ancestors clip away entirely is intersecting while it lies
        //         within rootBounds. Check what is left of it after the clips instead, edge-inclusively.
        geometry.intersects = maybe_intersection_rect.has_value();

        // 9. If targetArea is non-zero, let intersectionRatio be intersectionArea divided by targetArea.
        //    Otherwise, let intersectionRatio be 1 if isIntersecting is true, or 0 if isIntersecting is false.
        if (target_area != 0.0)
            geometry.intersection_ratio = (intersection_area / target_area).to_double();
        else
            geometry.intersection_ratio = geometry.intersects ? 1.0 : 0.0;
    }
    return true;
}

GC::ForeignCell* web_dom_document_intersection_observers(DOM::Document* document)
{
    return document->intersection_observers().ptr();
}

void web_dom_document_set_intersection_observers(DOM::Document* document, GC::ForeignCell* intersection_observers)
{
    document->set_intersection_observers(*intersection_observers);
}

GC::ForeignCell* web_dom_element_intersection_observer_registrations(DOM::Element* element)
{
    return element->intersection_observer_registrations().ptr();
}

void web_dom_element_set_intersection_observer_registrations(DOM::Element* element, GC::ForeignCell* registrations)
{
    element->set_intersection_observer_registrations(*registrations);
}

}
