/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TemporaryChange.h>
#include <LibGC/Heap.h>
#include <LibGC/Weak.h>
#include <LibGfx/Bitmap.h>
#include <LibWeb/ARIA/Roles.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/ElementBoxKind.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/Sizing.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleValues/DisplayStyleValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentObserver.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Response.h>
#include <LibWeb/HTML/BitmapDecodedImageData.h>
#include <LibWeb/HTML/CORSSettingAttribute.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLLinkElement.h>
#include <LibWeb/HTML/HTMLMapElement.h>
#include <LibWeb/HTML/HTMLPictureElement.h>
#include <LibWeb/HTML/HTMLSourceElement.h>
#include <LibWeb/HTML/ImageRequest.h>
#include <LibWeb/HTML/ListOfAvailableImages.h>
#include <LibWeb/HTML/Numbers.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/PotentialCORSRequest.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/SharedResourceRequest.h>
#include <LibWeb/HTML/SupportedImageTypes.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Layout/Box.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/PaintTiming/PaintTiming.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/PaintFacts.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/Platform/ImageCodecPlugin.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>

namespace Web::HTML {

#if defined(AK_OS_LINUX)
static_assert(sizeof(HTMLImageElement) == 560);
#endif

// NB: The steps of an image that finished loading run as a task of their own, in the order the images finished. An image
//     can finish loading in a document that is not fully active, where a task of the document would never run. The steps
//     run even if the document goes away first, as they end what delays a load event and may belong to another document
//     by then.
static void queue_image_task(GC::Ptr<DOM::Document const> document, GC::Ref<GC::Function<void()>> steps)
{
    if (document && !document->is_fully_active() && !document->is_decoded_svg())
        document = nullptr;
    main_thread_event_loop().task_queue().add(Task::create(Task::Source::DOMManipulation, document, steps, Task::Priority::Normal, steps));
}

void HTMLImageElement::set_needs_layout_update_or_repaint_after_image_data_change()
{
    CSS::record_element_replaced_content_input(*this);
    update_alt_text_shadow_tree();
    Painting::push_replaced_image_paint_facts(*this, *this);
    // What the new data changes of the image's box, the render state finds as it applies the mark: the data may arrive
    // in a task beside a frame in flight, which holds the boxes.
    Layout::RustFFI::FfiBoxMarks marks {};
    marks.image_data_changed = true;
    mark_box(marks);
}

// Publishes which box the image asks for. A box of the kind it asked for before is built again.
void HTMLImageElement::record_box_kind()
{
    CSS::record_element_box_kind(*this);
    auto box_kind = this->box_kind();
    if (exchange(m_recorded_box_kind, box_kind) != box_kind)
        set_needs_layout_tree_update(true, DOM::SetNeedsLayoutTreeUpdateReason::HTMLImageElementUpdateTheImageData);
}

static GC::Ref<DOM::Event> create_event_for_element(HTMLElement& element, Utf16FlyString const& event_name)
{
    return DOM::Event::create(event_name, HighResolutionTime::current_high_resolution_time(relevant_global_object(element)));
}

HTMLImageElement::HTMLImageElement(DOM::RustMadePrefix prefix)
    : HTMLElement(prefix)
{
    document().register_viewport_client(*this);
}

HTMLImageElement::~HTMLImageElement() = default;

// Pending image-data microtasks and fetch callbacks already retain the element;
// detached-image-load-survives-gc.html exercises that ownership directly.

void HTMLImageElement::finalize()
{
    Base::finalize();
    DOM::RustFFI::rust_html_image_finalize(&m_image_core);
    unregister_with_decoded_image_data_if_needed();
    document().unregister_viewport_client(*this);
}

void HTMLImageElement::initialize_element()
{
    m_current_request = ImageRequest::create();

    // AD-HOC: Create a DocumentObserver eagerly to handle document lifecycle changes.
    //         The document_became_inactive callback handles the navigation case by clearing the load event delayer.
    //         A document_became_active callback is set lazily by update_the_image_data() when
    //         needed to restart image loading after the document becomes active again.
    m_document_observer = DOM::DocumentObserver::create(document());
    m_document_observer->set_document_became_inactive(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        self.m_load_event_delayer.clear();
        // NB: decode() rejects once the node document is not fully active. Its lazy load resumption steps stay in
        //     place, so the image can still resume if the document becomes active again.
        self.settle_decodes_waiting_for_lazy_load(LazyLoadOutcome::Superseded);
    }));
}

static void update_dimension_attribute_source(HTMLImageElement& image)
{
    image.set_dimension_attribute_source(as_if<DOM::Element>(DOM::RustFFI::rust_html_image_dimension_attribute_source(&image)));
}

void HTMLImageElement::adopted_from(DOM::Document& old_document)
{
    old_document.unregister_viewport_client(*this);
    document().register_viewport_client(*this);
    m_image_document_zoom_level.clear();

    m_document_observer->retarget_for_adoption(document());

    if (m_load_event_delayer.has_value())
        m_load_event_delayer.emplace(document());

    m_cached_associated_map_element = nullptr;
    m_cached_associated_map_element_dom_tree_version.clear();

    // NB: decode() rejects once the node document is not fully active. A decode() waiting for the lazy load
    //     resumption steps would otherwise not notice, so reject it now.
    if (!document().is_fully_active())
        settle_decodes_waiting_for_lazy_load(LazyLoadOutcome::Superseded);

    // FIXME: The current and pending requests may still be pointing at the old document's SharedResourceRequests.
}

// https://html.spec.whatwg.org/multipage/embedded-content.html#the-img-element:html-element-moving-steps
void HTMLImageElement::moved_from(IsSubtreeRoot is_subtree_root, GC::Ptr<DOM::Node> old_ancestor)
{
    // The img HTML element moving steps, given movedNode, isSubtreeRoot, and oldAncestor are:
    Base::moved_from(is_subtree_root, old_ancestor);

    // 1. If isSubtreeRoot is true and oldAncestor is a picture element, then count this as a relevant mutation for
    //    movedNode.
    if (is_subtree_root == IsSubtreeRoot::Yes && is<HTMLPictureElement>(old_ancestor.ptr()))
        update_the_image_data();
    else
        update_dimension_attribute_source(*this);
}

// https://html.spec.whatwg.org/multipage/embedded-content.html#the-img-element:html-element-removing-steps
void HTMLImageElement::removed_from(IsSubtreeRoot is_subtree_root, DOM::Node* old_ancestor, DOM::Node& old_root)
{
    // The img HTML element removing steps, given removedNode, isSubtreeRoot, and oldAncestor are:
    Base::removed_from(is_subtree_root, old_ancestor, old_root);

    // 1. If isSubtreeRoot is true and oldAncestor is a picture element, then count this as a relevant mutation for
    //    removedNode.
    if (is_subtree_root == IsSubtreeRoot::Yes && is<HTMLPictureElement>(old_ancestor)) {
        m_is_child_of_picture = false;
        update_the_image_data();
    }

    // 2. Set removedNode's last auto-sizes width to null.
    m_last_auto_sizes_width = {};
}

void HTMLImageElement::set_resource_from_navigation_response(GC::Ref<SharedResourceRequest> resource)
{
    m_resource_from_navigation_response = resource;
    update_image_document_zoom();
}

void HTMLImageElement::update_image_document_zoom()
{
    auto zoom_level = document().page().client().zoom_level();
    m_image_document_zoom_level = zoom_level;

    // Fit against the viewport at 100% page zoom. Viewport units keep the fit responsive to window resizing.
    auto style = this->style();
    auto max_width = Utf16String::formatted("{}vw", 100 * zoom_level);
    auto max_height = Utf16String::formatted("{}vh", 100 * zoom_level);
    MUST(style->set_property(CSS::PropertyID::MaxWidth, max_width.utf16_view()));
    MUST(style->set_property(CSS::PropertyID::MaxHeight, max_height.utf16_view()));
}

void HTMLImageElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_resource_from_navigation_response);
    visitor.visit(m_current_request);
    visitor.visit(m_pending_request);
    visitor.visit(m_alt_text_node);
    visitor.visit(m_document_observer);
    visitor.visit(m_dimension_attribute_source);
    visitor.visit(m_cached_associated_map_element);
    visitor.visit(m_decodes_waiting_for_lazy_load);
    visit_lazy_loading_element(visitor);
}

// https://html.spec.whatwg.org/multipage/embedded-content.html#concept-img-dimension-attribute-source
DOM::Element const& HTMLImageElement::dimension_attribute_source() const
{
    if (m_dimension_attribute_source)
        return *m_dimension_attribute_source;
    return *this;
}

void HTMLImageElement::set_dimension_attribute_source(DOM::Element const* source)
{
    if (m_dimension_attribute_source.ptr() != source) {
        m_dimension_attribute_source = source;
        CSS::republish_presentational_hints(*this);
    }
}

// https://html.spec.whatwg.org/multipage/embedded-content.html#the-img-element:html-element-insertion-steps
void HTMLImageElement::inserted()
{
    Base::inserted();
    update_dimension_attribute_source(*this);

    // The img HTML element insertion steps, given insertedNode, are:
    // 1. If insertedNode's parent is a picture element, then, count this as a relevant mutation for insertedNode.
    // INTEROP: Other browsers and WPT only count this for an img that is inserted into its picture, not for one whose
    //          picture is inserted somewhere else.
    if (is<HTMLPictureElement>(parent()) && !exchange(m_is_child_of_picture, true))
        update_the_image_data();
}

static ReferrerPolicy::ReferrerPolicy referrer_policy_attribute_state(Optional<Utf16String> const& value)
{
    return ReferrerPolicy::from_string(value.value_or({})).value_or(ReferrerPolicy::ReferrerPolicy::EmptyString);
}

void HTMLImageElement::attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(name, old_value, value, namespace_);
    if (namespace_.has_value())
        return;

    // https://html.spec.whatwg.org/multipage/embedded-content.html#attr-img-loading
    // When the loading attribute's state is changed to the Eager state, the user agent must run these steps:
    if (name == HTML::AttributeNames::loading && lazy_loading_state(old_value) == LazyLoading::Lazy && lazy_loading_state(value) == LazyLoading::Eager) {
        // 1. Let resumptionSteps be the img element's lazy load resumption steps.
        // 3. Set the img's lazy load resumption steps to null.
        auto resumption_steps = take_lazy_load_resumption_steps_internal();

        // 2. If resumptionSteps is null, then return.
        if (resumption_steps) {
            // 4. Invoke resumptionSteps.
            resumption_steps->function()();
        }
    }

    // https://html.spec.whatwg.org/multipage/images.html#relevant-mutations
    // The element's crossorigin attribute's state is changed.
    if (!namespace_.has_value() && name == HTML::AttributeNames::crossorigin) {
        auto old_cors_setting = cors_setting();
        m_image_core.cors_setting = to_underlying(cors_setting_attribute_from_keyword(value.map([](auto const& value) { return value.utf16_view(); })));
        if (cors_setting() != old_cors_setting)
            update_the_image_data();
    }

    // The element's referrerpolicy attribute's state is changed.
    if (!namespace_.has_value() && name == HTML::AttributeNames::referrerpolicy) {
        if (referrer_policy_attribute_state(old_value) != referrer_policy_attribute_state(value))
            update_the_image_data();
    }

    // The element's src, srcset, or sizes attributes are set, changed, or removed.
    if (name == HTML::AttributeNames::sizes)
        update_the_image_data();

    if (name.is_one_of(HTML::AttributeNames::src, HTML::AttributeNames::srcset)) {
        update_the_image_data(true);
        // The attribute change can flip is_image_pending() immediately (e.g. an alt-rendering img
        // gains a source and now renders as blank space), while "update the image data" only
        // invalidates from its microtask. Refresh the alt representation now so layout queried
        // synchronously by script does not see the stale state.
        update_alt_text_shadow_tree();
    }

    if (name == HTML::AttributeNames::alt)
        update_alt_text_shadow_tree();

    if (name == HTML::AttributeNames::decoding) {
        if (value.has_value() && value->utf16_view().equals_ignoring_ascii_case(u"sync"sv))
            dbgln("FIXME: HTMLImageElement.decoding = 'sync' is not implemented yet");
    }

    if (name == HTML::AttributeNames::usemap) {
        m_cached_associated_map_element = nullptr;
        m_cached_associated_map_element_dom_tree_version.clear();
        document().set_image_map_areas_need_publication();
    }
}

CSS::ElementBoxKind HTMLImageElement::box_kind() const
{
    if (renders_as_alt_text() && !alt().is_empty())
        return CSS::ElementBoxKind::FromDisplay;
    return CSS::ElementBoxKind::Image;
}

void HTMLImageElement::create_alt_text_shadow_tree()
{
    VERIFY(!shadow_root());

    auto shadow_root = DOM::ShadowRoot::create(document(), *this, DOM::ShadowRootMode::Closed);
    shadow_root->set_user_agent_internal(true);
    set_shadow_root(shadow_root);

    auto wrapper = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
    // Keep the wrapper from introducing a block or a bidi isolate so the fallback behaves as
    // ordinary phrasing content.
    wrapper->set_attribute_value(HTML::AttributeNames::style, "display: inline; unicode-bidi: normal;"_utf16);
    m_alt_text_node = DOM::Text::create(document(), alt());
    MUST(wrapper->append_child(*m_alt_text_node));
    MUST(shadow_root->append_child(*wrapper));
}

void HTMLImageElement::remove_alt_text_shadow_tree()
{
    // A new request can stop the image rendering as its alternative text, which changes the box it asks for.
    record_box_kind();
    if (!m_alt_text_node)
        return;

    set_shadow_root(nullptr);
    m_alt_text_node = nullptr;
}

void HTMLImageElement::update_alt_text_shadow_tree()
{
    // Whether the image renders as its alternative text decides which box it asks for.
    record_box_kind();
    auto alt_text = alt();
    if (!renders_as_alt_text() || alt_text.is_empty()) {
        remove_alt_text_shadow_tree();
        return;
    }

    if (!m_alt_text_node) {
        create_alt_text_shadow_tree();
        return;
    }

    m_alt_text_node->set_data(alt_text);
}

// https://html.spec.whatwg.org/multipage/embedded-content.html#img-dimensions
HTMLImageElement::Dimensions HTMLImageElement::dimensions(DOM::UpdateLayoutReason update_layout_reason) const
{
    // 1. Let naturalDimensions be null.
    Optional<CSSPixelSize> natural_dimensions;

    // 2. If image is available, then set naturalDimensions to image's density-corrected natural width and height.
    if (m_current_request && m_current_request->is_available())
        natural_dimensions = density_corrected_natural_width_and_height();

    // 3. Return the result of determining the dimensions of image given naturalDimensions.
    return determine_the_dimensions(natural_dimensions, update_layout_reason);
}

// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#determine-dimensions
HTMLImageElement::Dimensions HTMLImageElement::determine_the_dimensions(Optional<CSSPixelSize> natural_dimensions, DOM::UpdateLayoutReason update_layout_reason) const
{
    Layout::ForcedReadScope read { document() };
    const_cast<DOM::Document&>(document()).update_layout_if_needed_for_node(*this, update_layout_reason);

    // 1. If element is being rendered, then return the width and height of element's content box, in CSS pixels. [CSS]
    if (auto const* layout_node = this->layout_node(read); layout_node && Painting::has_committed_box(*layout_node)) {
        auto content_size = Painting::content_size(*layout_node);
        return { content_size.width().to_double(), content_size.height().to_double() };
    }

    // 2. Let width and height be 0.
    // NB: These are doubles, as attribute values can exceed the range of CSSPixels.
    double width = 0;
    double height = 0;

    // 3. If naturalDimensions is not null, then set width to naturalDimensions's width and height to naturalDimensions's
    //    height.
    if (natural_dimensions.has_value()) {
        width = natural_dimensions->width().to_double();
        height = natural_dimensions->height().to_double();
    }

    // 4. If element has a width attribute:
    if (auto width_attribute = get_attribute(HTML::AttributeNames::width); width_attribute.has_value()) {
        // 1. Let attributeWidth be the result of parsing that attribute's value.
        auto attribute_width = parse_non_negative_integer(*width_attribute);

        // 2. If attributeWidth is not an error, then set width to attributeWidth.
        // AD-HOC: Like the reflection of an unsigned long, a value above 2147483647 counts as an error.
        if (attribute_width.has_value() && *attribute_width <= 2147483647)
            width = *attribute_width;
    }

    // 5. If element has a height attribute:
    if (auto height_attribute = get_attribute(HTML::AttributeNames::height); height_attribute.has_value()) {
        // 1. Let attributeHeight be the result of parsing that attribute's value.
        auto attribute_height = parse_non_negative_integer(*height_attribute);

        // 2. If attributeHeight is not an error, then set height to attributeHeight.
        // AD-HOC: Like the reflection of an unsigned long, a value above 2147483647 counts as an error.
        if (attribute_height.has_value() && *attribute_height <= 2147483647)
            height = *attribute_height;
    }

    // 6. Return a width of width and a height of height, in CSS pixels.
    return { width, height };
}

// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-width
WebIDL::UnsignedLong HTMLImageElement::width() const
{
    // The width getter steps are to return the width of this's dimensions.
    return static_cast<WebIDL::UnsignedLong>(dimensions(DOM::UpdateLayoutReason::HTMLImageElementWidth).width);
}

void HTMLImageElement::set_width(WebIDL::UnsignedLong width)
{
    if (width > 2147483647)
        width = 0;
    set_attribute_value(HTML::AttributeNames::width, Utf16String::number(width));
}

// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-height
WebIDL::UnsignedLong HTMLImageElement::height() const
{
    // The height getter steps are to return the height of this's dimensions.
    return static_cast<WebIDL::UnsignedLong>(dimensions(DOM::UpdateLayoutReason::HTMLImageElementHeight).height);
}

void HTMLImageElement::set_height(WebIDL::UnsignedLong height)
{
    if (height > 2147483647)
        height = 0;
    set_attribute_value(HTML::AttributeNames::height, Utf16String::number(height));
}

static float current_pixel_density_or_default(ImageRequest const& image_request)
{
    auto density = image_request.current_pixel_density();
    if (density <= 0)
        return 1.0f;
    return density;
}

static Optional<CSSPixels> density_correct_dimension(Optional<CSSPixels> dimension, float density)
{
    if (!dimension.has_value())
        return {};
    return CSSPixels::nearest_value_for(dimension->to_double() / density);
}

// https://html.spec.whatwg.org/multipage/images.html#density-corrected-intrinsic-width-and-height
CSSPixelSize HTMLImageElement::density_corrected_natural_width_and_height() const
{
    VERIFY(m_current_request);

    // 1. Let density be img's current request's current pixel density.
    auto density = current_pixel_density_or_default(*m_current_request);

    // 2. Let dimensions be img's current request's preferred density-corrected dimensions.
    auto const& dimensions = m_current_request->preferred_density_corrected_dimensions();

    // 3. If dimensions is not null, then set dimensions's width to dimensions's width divided by density, set
    //    dimensions's height to dimensions's height divided by density, and return dimensions.
    if (dimensions.has_value())
        return { CSSPixels::nearest_value_for(dimensions->width() / density), CSSPixels::nearest_value_for(dimensions->height() / density) };

    // 4. Let intrinsicWidth, intrinsicHeight, and intrinsicRatio be img's intrinsic width, intrinsic height, and
    //    intrinsic aspect ratio, if any, respectively.
    Optional<CSSPixels> intrinsic_width;
    Optional<CSSPixels> intrinsic_height;
    Optional<CSSPixelFraction> intrinsic_ratio;
    if (auto const& data = decoded_image_data()) {
        intrinsic_width = data->intrinsic_width();
        intrinsic_height = data->intrinsic_height();
        intrinsic_ratio = data->intrinsic_aspect_ratio();
    }

    // 5. If intrinsicWidth is not absent, then set intrinsicWidth to intrinsicWidth divided by density.
    intrinsic_width = density_correct_dimension(intrinsic_width, density);

    // 6. If intrinsicHeight is not absent, then set intrinsicHeight to intrinsicHeight divided by density.
    intrinsic_height = density_correct_dimension(intrinsic_height, density);

    // 7. Return the result of applying the default sizing algorithm with intrinsicWidth, intrinsicHeight, and
    //    intrinsicRatio, using a default object size of 300 by 150.
    return CSS::run_default_sizing_algorithm({}, {}, { intrinsic_width, intrinsic_height, intrinsic_ratio }, { 300, 150 });
}

// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-naturalwidth
unsigned HTMLImageElement::natural_width() const
{
    // 1. If the image is not available, then return 0.
    if (!m_current_request || !m_current_request->is_available())
        return 0;

    // 2. Return the respective component of the image's density-corrected natural width and height, in CSS pixels. [CSS]
    return density_corrected_natural_width_and_height().width().to_int();
}

// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-naturalheight
unsigned HTMLImageElement::natural_height() const
{
    // 1. If the image is not available, then return 0.
    if (!m_current_request || !m_current_request->is_available())
        return 0;

    // 2. Return the respective component of the image's density-corrected natural width and height, in CSS pixels. [CSS]
    return density_corrected_natural_width_and_height().height().to_int();
}

// INTEROP: Scrolling the document moves the result like scrolling any other scroll container does, rather than leaving
//          it relative to the initial containing block origin.
static CSSPixelPoint first_border_box_origin_ignoring_transforms(Layout::Node const& layout_node)
{
    auto offset = Painting::offset_to_viewport_ignoring_transforms(layout_node);
    return Painting::absolute_border_box_rect(layout_node).location().translated(offset);
}

// https://drafts.csswg.org/cssom-view/#dom-htmlimageelement-x
int HTMLImageElement::x() const
{
    // The x attribute, on getting, must return the scaled x-coordinate of the left border edge of the first box
    // associated with the element, relative to the initial containing block origin, ignoring any transforms that apply
    // to the element and its ancestors, or zero if there is no box.
    Layout::ForcedReadScope read { document() };
    const_cast<DOM::Document&>(document()).update_layout_if_needed_for_node(*this, DOM::UpdateLayoutReason::HTMLImageElementX);

    auto const* layout_node = this->layout_node(read);
    if (!layout_node || !Painting::has_committed_box(*layout_node))
        return 0;

    return first_border_box_origin_ignoring_transforms(*layout_node).x().to_int();
}

// https://drafts.csswg.org/cssom-view/#dom-htmlimageelement-y
int HTMLImageElement::y() const
{
    // The y attribute, on getting, must return the scaled y-coordinate of the top border edge of the first box
    // associated with the element, relative to the initial containing block origin, ignoring any transforms that apply
    // to the element and its ancestors, or zero if there is no box.
    Layout::ForcedReadScope read { document() };
    const_cast<DOM::Document&>(document()).update_layout_if_needed_for_node(*this, DOM::UpdateLayoutReason::HTMLImageElementY);

    auto const* layout_node = this->layout_node(read);
    if (!layout_node || !Painting::has_committed_box(*layout_node))
        return 0;

    return first_border_box_origin_ignoring_transforms(*layout_node).y().to_int();
}

// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-complete
bool HTMLImageElement::complete() const
{
    return DOM::RustFFI::rust_html_image_complete(this, &m_image_core);
}

// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-currentsrc
Utf16String HTMLImageElement::current_src() const
{
    // The currentSrc IDL attribute must return the img element's current request's current URL.
    return m_current_request->current_url();
}

// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-decode
GC::Ref<WebIDL::Promise> HTMLImageElement::decode() const
{
    auto promise = WebIDL::create_promise_for(*this);
    decode(promise);
    return promise;
}

// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-decode
void HTMLImageElement::decode(GC::Ref<WebIDL::Promise> promise) const
{
    // 1. Let promise be a new promise.

    // 2. Queue a microtask to perform the following steps:
    queue_a_microtask(&document(), GC::create_function(GC::Heap::the(), GC::captures(*this, promise), [](auto& self, auto& promise) {
        // 1. Let global be this's relevant global object.
        auto& global = relevant_global_object(self);

        auto reject_promise = GC::create_function(GC::Heap::the(), GC::captures(self, promise), [](auto& self, auto& promise, Utf16String const& message) {
            auto exception = WebIDL::EncodingError::create(message);
            HTML::TemporaryExecutionContext context(self.document().relevant_settings_object());
            WebIDL::reject_promise(promise, exception);
        });

        auto queue_reject_task = GC::create_function(GC::Heap::the(), GC::captures(reject_promise, global), [](auto& reject_promise, auto& global, Utf16String const& message) {
            queue_global_task(Task::Source::DOMManipulation, global, GC::create_function(GC::Heap::the(), GC::captures(reject_promise, message), [](auto& reject_promise, auto& message) {
                reject_promise->function()(message);
            }));
        });

        auto queue_resolve_task = GC::create_function(GC::Heap::the(), GC::captures(self, promise, global), [](auto& self, auto& promise, auto& global) {
            queue_global_task(Task::Source::DOMManipulation, global, GC::create_function(GC::Heap::the(), GC::captures(self, promise), [](auto& self, auto& promise) {
                HTML::TemporaryExecutionContext context(self.document().relevant_settings_object());
                WebIDL::resolve_promise(promise);
            }));
        });

        // 2. If any of the following are true:
        //    - this's node document is not fully active;
        if (!self.document().is_fully_active()) {
            // then reject promise with an "EncodingError" DOMException.
            reject_promise->function()("Node document not fully active"_utf16);
            return;
        }

        //    - or this's current request's state is broken,
        auto& current_request = *self.m_current_request;
        if (current_request.state() == ImageRequest::State::Broken) {
            // then reject promise with an "EncodingError" DOMException.
            reject_promise->function()("Current request state is broken"_utf16);
            return;
        }

        auto expected_request = self.m_current_request;
        auto weak_this = GC::Weak<HTMLImageElement> { self };

        // 3. Otherwise, in parallel wait for one of the following cases to occur, and perform the corresponding actions:
        if (current_request.state() == ImageRequest::State::CompletelyAvailable) {
            queue_resolve_task->function()();
            return;
        }

        if (!current_request.shared_resource_request()) {
            queue_reject_task->function()("Current request changed or was mutated"_utf16);
            return;
        }

        auto wait_for_fetch = GC::create_function(GC::Heap::the(), GC::captures(weak_this, expected_request, queue_resolve_task, queue_reject_task), [](auto& weak_this, auto& expected_request, auto& queue_resolve_task, auto& queue_reject_task) {
            // NB: A deferred lazy image runs this when it resumes, or when a newer update of its image data retires the
            //     deferred continuation, after which the current request may already have changed.
            if (weak_this && weak_this->m_current_request != expected_request) {
                queue_reject_task->function()("Current request changed or was mutated"_utf16);
                return;
            }
            expected_request->add_callbacks_without_delaying_the_load_event(
                // AD-HOC: Queue a task to preserve ordering relative to update_the_image_data's step 16, which is queued the
                //         same way. Otherwise decode() can resolve before the current request transitions to
                //         CompletelyAvailable, leaving the image dimensions at zero when callers inspect them.
                GC::create_function(GC::Heap::the(), GC::captures(weak_this, expected_request, queue_resolve_task, queue_reject_task), [](auto& weak_this, auto& expected_request, auto& queue_resolve_task, auto& queue_reject_task) {
                    queue_image_task(weak_this ? &weak_this->document() : nullptr, GC::create_function(GC::Heap::the(), GC::captures(weak_this, expected_request, queue_resolve_task, queue_reject_task), [](auto& weak_this, auto& expected_request, auto& queue_resolve_task, auto& queue_reject_task) {
                        if (!weak_this) {
                            queue_reject_task->function()("Image element no longer available"_utf16);
                            return;
                        }
                        auto& image = *weak_this;

                        if (!image.document().is_fully_active()) {
                            queue_reject_task->function()("Node document not fully active"_utf16);
                            return;
                        }
                        if (image.m_current_request != expected_request) {
                            queue_reject_task->function()("Current request changed or was mutated"_utf16);
                            return;
                        }
                        if (image.current_request().state() == ImageRequest::State::Broken) {
                            queue_reject_task->function()("Current request state is broken"_utf16);
                            return;
                        }
                        queue_resolve_task->function()();
                    }));
                }),
                GC::create_function(GC::Heap::the(), GC::captures(weak_this, expected_request, queue_reject_task), [](auto& weak_this, auto& expected_request, auto& queue_reject_task) {
                    if (!weak_this) {
                        queue_reject_task->function()("Image element no longer available"_utf16);
                        return;
                    }
                    auto& image = *weak_this;

                    if (!image.document().is_fully_active()) {
                        queue_reject_task->function()("Node document not fully active"_utf16);
                        return;
                    }

                    if (image.m_current_request != expected_request) {
                        queue_reject_task->function()("Current request changed or was mutated"_utf16);
                        return;
                    }
                    queue_reject_task->function()("Current request state is broken"_utf16);
                }));
        });

        // NB: A deferred lazy image only adds its own callbacks to the shared request once it resumes. Waiting on the
        //     request before then could resolve the promise when another image completes the same fetch, while this
        //     image's request is still unavailable.
        if (self.has_lazy_load_resumption_steps()) {
            const_cast<HTMLImageElement&>(self).m_decodes_waiting_for_lazy_load.append(GC::create_function(GC::Heap::the(), GC::captures(wait_for_fetch, queue_reject_task), [](auto& wait_for_fetch, auto& queue_reject_task, LazyLoadOutcome outcome) {
                if (outcome == LazyLoadOutcome::Superseded) {
                    queue_reject_task->function()("Current request changed or was mutated"_utf16);
                    return;
                }
                wait_for_fetch->function()();
            }));
            return;
        }

        wait_for_fetch->function()();
    }));

    // 3. Return promise.
}

// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-a-hash-name-reference
static GC::Ptr<HTMLMapElement> parse_hash_name_reference_to_map_element(Utf16View string, DOM::Node& scope)
{
    // 1. If the string being parsed does not contain a U+0023 NUMBER SIGN character, or if the first such character
    //    in the string is the last character in the string, then return null.
    auto hash_offset = string.find_code_unit_offset('#');
    if (!hash_offset.has_value() || *hash_offset == string.length_in_code_units() - 1)
        return {};

    // 2. Let s be the string from the character immediately after the first U+0023 NUMBER SIGN character in the
    //    string being parsed up to the end of that string.
    auto s = string.substring_view(*hash_offset + 1);

    // 3. Return the first element of type type in scope's tree, in tree order, that has an id or name attribute
    //    whose value is s, or null if there is no such element.
    GC::Ptr<HTMLMapElement> result;
    scope.root().for_each_in_inclusive_subtree_of_type<HTMLMapElement>([&](HTMLMapElement& map_element) {
        auto name = map_element.attribute(HTML::AttributeNames::name);
        if ((map_element.id().has_value() && *map_element.id() == s) || (name.has_value() && name->utf16_view() == s)) {
            result = map_element;
            return TraversalDecision::Break;
        }
        return TraversalDecision::Continue;
    });
    return result;
}

// https://html.spec.whatwg.org/multipage/image-maps.html#image-map-processing-model
GC::Ptr<HTMLImageElement> HTMLImageElement::first_associated_with_area(HTMLElement const& area, Function<bool(HTMLImageElement&)> const& predicate)
{
    VERIFY(area.is_html_area_element());
    auto const* map_element = area.first_ancestor_of_type<HTMLMapElement>();
    if (!map_element)
        return {};

    GC::Ptr<HTMLImageElement> first_image;
    const_cast<DOM::Node&>(map_element->root()).for_each_in_inclusive_subtree_of_type<HTMLImageElement>([&](HTMLImageElement& image_element) {
        if (image_element.associated_map_element().ptr() != map_element || !predicate(image_element))
            return TraversalDecision::Continue;
        first_image = image_element;
        return TraversalDecision::Break;
    });
    return first_image;
}

void HTMLImageElement::repaint_images_associated_with_area(HTMLElement const& area)
{
    first_associated_with_area(area, [](HTMLImageElement& image_element) {
        image_element.set_needs_repaint();
        return false;
    });
}

GC::Ptr<HTMLMapElement> HTMLImageElement::associated_map_element()
{
    // If an img element has a usemap attribute specified, user agents must process it as follows:
    auto usemap = attribute(HTML::AttributeNames::usemap);
    if (!usemap.has_value())
        return {};

    // OPTIMIZATION: Resolving the map element walks the entire tree, so the result is cached until the DOM changes.
    if (m_cached_associated_map_element_dom_tree_version == dom_tree_version())
        return m_cached_associated_map_element;

    // 1. Parse the attribute's value using the rules for parsing a hash-name reference to a map element, with the
    //    element as the context node. This will return either an element (the map) or null.
    // 2. If that returned null, then return. The image is not associated with an image map after all.
    // NB: Step 3 is performed when the image's areas are published for hit testing, and the Rust
    //     ImageMapAreaColumn::area_for_point() answers which of them a pointing device interacts with.
    m_cached_associated_map_element = parse_hash_name_reference_to_map_element(usemap->utf16_view(), *this);
    m_cached_associated_map_element_dom_tree_version = dom_tree_version();
    return m_cached_associated_map_element;
}

Optional<ARIA::Role> HTMLImageElement::default_role() const
{
    // https://www.w3.org/TR/html-aria/#el-img
    // https://www.w3.org/TR/html-aria/#el-img-no-alt
    // https://w3c.github.io/aria/#image
    // NOTE: The "image" role value is a synonym for the older "img" role value; however, the el-img test in
    //       https://wpt.fyi/results/html-aam/roles.html expects the value to be "image" (not "img").
    if (!alt().is_empty())
        return ARIA::Role::image;
    // https://www.w3.org/TR/html-aam/#el-img-empty-alt
    // An img whose alt is empty is decorative, and its implicit role none keeps it out of the accessibility tree. But
    // an accessible name from another naming mechanism restores the image role — and that's aria-label or
    // aria-labelledby: a title doesn't override an empty alt, and an empty or whitespace-only aria-label names
    // nothing (the el-img-empty-alt-* tests in https://wpt.fyi/results/html-aam/roles-contextual.html). The
    // aria-labelledby check is the one the name computation makes, so the role comes back exactly when a name would.
    // WebKit does the same (hasARIAAccNameAttribute() in AccessibilityRenderObject::computeIsIgnored()); Blink
    // (AXNodeObject::ShouldIncludeBasedOnSemantics()) and Gecko (nsAccessibilityService::ShouldCreateImgAccessible())
    // keep the img for any ARIA attribute, an empty one included, and fail the empty and whitespace-only tests.
    if (auto label = aria_label(); label.has_value() && !label->utf16_view().is_ascii_whitespace())
        return ARIA::Role::image;
    if (auto labelled_by = aria_labelled_by(); labelled_by.has_value() && DOM::Node::first_valid_id(*labelled_by, document()).has_value())
        return ARIA::Role::image;
    // https://www.w3.org/TR/html-aria/#el-img-empty-alt
    // NOTE: The "none" role value is a synonym for the older "presentation" role value; however, the el-img-alt-no-value
    //       test in https://wpt.fyi/results/html-aam/roles.html expects the value to be "none" (not "presentation").
    return ARIA::Role::none;
}

// https://html.spec.whatwg.org/multipage/images.html#update-the-image-data
void HTMLImageElement::update_the_image_data(bool restart_animations, bool maybe_omit_events)
{
    update_dimension_attribute_source(*this);

    // NB: This selects a source for the viewport as it is, so only another viewport is a change in the environment.
    m_last_seen_viewport_size = document().viewport_rect().size();

    u8 flags = (restart_animations ? DOM::RustFFI::IMAGE_CONTINUATION_RESTART_ANIMATIONS : 0) | (maybe_omit_events ? DOM::RustFFI::IMAGE_CONTINUATION_MAYBE_OMIT_EVENTS : 0);
    DOM::RustFFI::rust_html_image_update_the_image_data(this, &m_image_core, flags);
}

void HTMLImageElement::retire_lazy_load_continuation()
{
    DOM::RustFFI::rust_html_image_retire_lazy_load_continuation(this, &m_image_core);
}

// NB: A decode() call on a deferred lazy image waits for its lazy load resumption steps. If those resume the fetch, the
//     call waits for the fetch to finish. If a newer update of the image data superseded them, or the current request
//     was replaced or became broken, the call rejects.
void HTMLImageElement::settle_decodes_waiting_for_lazy_load(LazyLoadOutcome outcome)
{
    GC::RootVector decodes { move(m_decodes_waiting_for_lazy_load) };
    for (auto& decode : decodes)
        decode->function()(outcome);
}

static ListOfAvailableImages::Key list_of_available_images_key(DOM::Document const& document, Utf16String url, CORSSettingAttribute mode)
{
    ListOfAvailableImages::Key key;
    key.url = move(url);
    key.mode = mode;
    if (mode != CORSSettingAttribute::NoCORS)
        key.origin = document.origin();
    return key;
}

// NB: Where the list of available images has an entry for url_string, makes the current request a completely available
//     one with its image data, see ImageRequestStep::UseAvailableImage.
bool HTMLImageElement::use_available_image(DOM::RustFFI::ImageRequestStep step, Utf16String const& url_string, float pixel_density)
{
    auto* entry = document().list_of_available_images().get(list_of_available_images_key(document(), url_string, cors_setting()));
    if (!entry)
        return false;

    entry->ignore_higher_layer_caching = true;
    unregister_with_decoded_image_data_if_needed();
    abort_the_image_request(m_current_request);
    abort_the_image_request(m_pending_request);
    m_pending_request = nullptr;
    if (step == DOM::RustFFI::ImageRequestStep::UseAvailableImageForSelectedSource)
        m_load_event_delayer.clear();

    m_current_request = ImageRequest::create();
    m_current_request->set_image_data(entry->image_data);
    m_current_request->set_state(ImageRequest::State::CompletelyAvailable);
    m_current_request->set_current_pixel_density(pixel_density);
    register_with_decoded_image_data_if_needed();
    retire_lazy_load_continuation();
    m_current_request->prepare_for_presentation(*this);
    set_needs_layout_update_or_repaint_after_image_data_change();
    return true;
}

// NB: The function continues at `continuation` with what `state` holds, which it keeps alive until then.
GC::Ref<GC::Function<void()>> HTMLImageElement::continuation(DOM::RustFFI::ImageContinuation continuation, DOM::RustFFI::ImageContinuationState const& state)
{
    auto string = [](FlatPtr raw) { return raw ? Utf16String::from_raw(raw) : Utf16String {}; };
    return GC::create_function(GC::Heap::the(),
        GC::captures(*this, continuation, static_cast<ImageRequest*>(state.image_request), static_cast<DOM::Document*>(state.document), string(state.url), string(state.previous_url), string(state.selected_source), state.update_the_image_data_count, state.flags, state.cors_setting),
        [](auto& self, auto& continuation, auto& image_request, auto& document, auto& url, auto& previous_url, auto& selected_source, auto& count, auto& flags, auto& cors_setting) {
            DOM::RustFFI::ImageContinuationState state { image_request, static_cast<DOM::Document*>(document), url.raw_identity(), previous_url.raw_identity(), selected_source.raw_identity(), count, flags, cors_setting };
            (void)DOM::RustFFI::rust_html_image_continue(&self, &self.m_image_core, continuation, &state);
        });
}

void HTMLImageElement::await_the_fetch(DOM::RustFFI::ImageContinuationState const& state)
{
    using enum DOM::RustFFI::ImageContinuation;
    static_cast<ImageRequest*>(state.image_request)->add_callbacks(continuation(FetchFinished, state), continuation(FetchFailed, state), GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) { self.m_load_event_delayer.clear(); }), state.flags & DOM::RustFFI::IMAGE_CONTINUATION_DELAYS_LOAD_EVENT ? SharedResourceRequest::DelaysLoadEvent::Yes : SharedResourceRequest::DelaysLoadEvent::No);
}

// https://html.spec.whatwg.org/multipage/images.html#update-the-image-data
// https://html.spec.whatwg.org/multipage/images.html#img-environment-changes
NonnullRefPtr<Fetch::Infrastructure::Request> HTMLImageElement::create_image_fetch_request(DOM::RustFFI::ImageContinuation continuation, DOM::RustFFI::ImageContinuationState const& state)
{
    // AD-HOC: create_potential_CORS_request expects a url, but the following step passes a URL string.
    auto url_record = document().encoding_parse_url(Utf16String::from_raw(state.selected_source));
    VERIFY(url_record.has_value());

    // Let request be the result of creating a potential-CORS request given urlString, "image", and the current state of
    // the element's crossorigin content attribute.
    auto request = create_potential_CORS_request(*url_record, Fetch::Infrastructure::Request::Destination::Image, cors_setting());

    // Set request's client to the element's node document's relevant settings object.
    request->set_client(document().relevant_settings_object().address());

    // AD-HOC: The spec doesn't set an initiator type for img requests, so they would never report resource timing.
    //         Spec PR: https://github.com/whatwg/html/pull/13101
    request->set_initiator_type(Fetch::Infrastructure::Request::InitiatorType::IMG);

    // If the element uses srcset or picture, set request's initiator to "imageset".
    if (state.flags & DOM::RustFFI::IMAGE_CONTINUATION_INITIATOR_IS_IMAGESET)
        request->set_initiator(Fetch::Infrastructure::Request::Initiator::ImageSet);

    // Set request's referrer policy to the current state of the element's referrerpolicy attribute.
    request->set_referrer_policy(ReferrerPolicy::from_string(attribute(HTML::AttributeNames::referrerpolicy).value_or({})).value_or(ReferrerPolicy::ReferrerPolicy::EmptyString));

    // Set request's priority to the current state of the element's fetchpriority attribute.
    // FIXME: "React to changes in the environment" does not set the priority yet.
    if (continuation != DOM::RustFFI::ImageContinuation::FetchTheImageForEnvironment)
        request->set_priority(Fetch::Infrastructure::request_priority_from_string(attribute(HTML::AttributeNames::fetchpriority).value_or({})).value_or(Fetch::Infrastructure::Request::Priority::Auto));
    return request;
}

void HTMLImageElement::rust_queue_image_continuation(DOM::Node* node, DOM::RustFFI::ImageContinuation continuation, DOM::RustFFI::ImageContinuationState const* state)
{
    using enum DOM::RustFFI::ImageContinuation;
    auto& image = as<HTMLImageElement>(*node);
    auto* image_request = static_cast<ImageRequest*>(state->image_request);
    switch (continuation) {
    case UpdateTheImageDataWhenFullyActive:
        image.m_document_observer->set_document_became_active(GC::create_function(GC::Heap::the(), GC::captures(image, image.continuation(continuation, *state)), [](auto& self, auto& steps) {
            queue_a_microtask(&self.document(), steps);
        }));
        return;
    case RestOfUpdateTheImageData:
        queue_a_microtask(&image.document(), image.continuation(continuation, *state));
        return;
    case AvailableImageTask:
    case NoSelectedSourceTask:
    case InvalidSelectedSourceTask:
    case RestartTheAnimationTask:
    case EnvironmentImageTask:
        image.queue_an_element_task(HTML::Task::Source::DOMManipulation, image.continuation(continuation, *state));
        return;
    case FetchSucceeded:
    case EnvironmentFetchSucceeded:
        queue_image_task(image.document(), image.continuation(continuation, *state));
        return;
    case AwaitTheFetch:
        image.await_the_fetch(*state);
        return;
    case FetchTheImage: {
        auto request = image.create_image_fetch_request(continuation, *state);
        image.await_the_fetch(*state);
        image_request->fetch_image(request);
        return;
    }
    case DeferFetchingTheImage:
        image.set_lazy_load_resumption_steps(GC::create_function(GC::Heap::the(),
            GC::captures(image, image.create_image_fetch_request(continuation, *state), image_request, static_cast<DOM::Document*>(state->document), Utf16String::from_raw(state->url), Utf16String::from_raw(state->previous_url), state->update_the_image_data_count, state->flags, state->cors_setting),
            [](auto& self, auto& request, auto& image_request, auto& observing_document, auto& url, auto& previous_url, auto& count, auto& flags, auto& cors_setting) {
                // NB: Unobserve in the document which registered the image, including after adoption.
                observing_document->stop_intersection_observing_a_lazy_loading_element(self);
                DOM::RustFFI::ImageContinuationState state { image_request, static_cast<DOM::Document*>(observing_document), url.raw_identity(), previous_url.raw_identity(), 0, count, flags, cors_setting };
                auto resumes = DOM::RustFFI::rust_html_image_continue(&self, &self.m_image_core, LazyLoadResumption, &state);
                if (resumes) {
                    // NB: The request's client is the observing document's settings object, so its fetch result belongs
                    //     to that document even if the image was adopted into another one since.
                    self.await_the_fetch(state);
                    image_request->fetch_image(request);
                }
                self.settle_decodes_waiting_for_lazy_load(resumes ? LazyLoadOutcome::Resumed : LazyLoadOutcome::Superseded);
            }));
        image.document().start_intersection_observing_a_lazy_loading_element(image);
        return;
    case FetchTheImageForEnvironment: {
        auto request = image.create_image_fetch_request(continuation, *state);
        image_request->add_callbacks(image.continuation(EnvironmentFetchFinished, *state), GC::create_function(GC::Heap::the(), GC::captures(image), [](auto& self) {
            self.m_pending_request = nullptr;
        }));
        image_request->fetch_image(request);
        return;
    }
    case FetchFinished:
    case FetchFailed:
    case LazyLoadResumption:
    case EnvironmentFetchFinished:
        break;
    }
    VERIFY_NOT_REACHED();
}

size_t HTMLImageElement::rust_image_request_step(DOM::Node* node, DOM::RustFFI::ImageRequestStep step, void* raw_request, size_t string, double number, DOM::Node* document)
{
    using enum DOM::RustFFI::ImageRequestStep;
    auto& image = as<HTMLImageElement>(*node);
    auto* request = static_cast<ImageRequest*>(raw_request);
    auto url = [&] { return Utf16String::from_raw(string); };
    auto cors_setting = static_cast<CORSSettingAttribute>(number);
    switch (step) {
    case IsFullyActive:
        return image.document().is_fully_active();
    case CurrentRequest:
        return bit_cast<FlatPtr>(image.m_current_request.ptr());
    case PendingRequest:
        return bit_cast<FlatPtr>(image.m_pending_request.ptr());
    case RequestState:
        return to_underlying(request->state());
    case SetRequestState:
        request->set_state(static_cast<ImageRequest::State>(number));
        return 0;
    case RequestCurrentUrl:
        return Utf16String { request->current_url() }.into_raw();
    case SetRequestCurrentUrl:
        request->set_current_url(image.document(), url(), image.cors_setting());
        return 0;
    case CurrentPixelDensityIs:
        return static_cast<float>(number) == image.m_current_request->current_pixel_density();
    case RequestWasAborted:
        return request->was_aborted();
    case RequestIsAvailableOrFetching:
        return request->is_available() || request->is_fetching();
    case EncodingParseAndSerializeUrl:
        if (auto url_string = image.document().encoding_parse_and_serialize_url(url()); url_string.has_value())
            return url_string.release_value().into_raw();
        return 0;
    case WillLazyLoadElement:
        return image.will_lazy_load_element();
    case ClearLoadEventDelayer:
        image.m_load_event_delayer.clear();
        return 0;
    case DelayLoadEvent:
        image.m_load_event_delayer.emplace(image.document());
        return 0;
    case UseAvailableImage:
    case UseAvailableImageForSelectedSource:
        return image.use_available_image(step, url(), static_cast<float>(number));
    case AbortCurrentAndPendingRequests:
        image.unregister_with_decoded_image_data_if_needed();
        abort_the_image_request(image.m_current_request);
        abort_the_image_request(image.m_pending_request);
        return 0;
    case StopDelayingTheLoadEventForAbortedRequests:
        image.stop_delaying_the_load_event_for_aborted_requests();
        return 0;
    case AbortPendingRequest:
        abort_the_image_request(image.m_pending_request);
        return 0;
    case ClearPendingRequest:
        image.m_pending_request = nullptr;
        return 0;
    case ImageDataChanged:
        image.set_needs_layout_update_or_repaint_after_image_data_change();
        return 0;
    case RestartTheAnimation:
        image.restart_the_animation();
        return 0;
    case RunLazyLoadResumptionSteps: {
        auto resumption_steps = image.take_lazy_load_resumption_steps_internal();
        if (!resumption_steps)
            return 0;
        resumption_steps->function()();
        return 1;
    }
    case RejectDecodesWaitingForLazyLoad:
        image.settle_decodes_waiting_for_lazy_load(LazyLoadOutcome::Superseded);
        return 0;
    case CreateImageRequest:
    case CreateImageRequestForEnvironment: {
        auto image_request = ImageRequest::create();
        if (auto resource = step == CreateImageRequest ? exchange(image.m_resource_from_navigation_response, nullptr) : nullptr)
            image_request->set_current_url(url(), *resource);
        else
            image_request->set_current_url(image.document(), url(), image.cors_setting());
        image_request->set_current_pixel_density(static_cast<float>(number));
        return bit_cast<FlatPtr>(image_request.ptr());
    }
    case SetCurrentRequest:
        image.unregister_with_decoded_image_data_if_needed();
        image.m_current_request = request;
        image.register_with_decoded_image_data_if_needed();
        image.retire_lazy_load_continuation();
        CSS::record_element_replaced_content_input(image);
        return 0;
    case SetPendingRequest:
        image.m_pending_request = request;
        return 0;
    case RemoveAltTextShadowTree:
        image.remove_alt_text_shadow_tree();
        return 0;
    case SetImageDataFromFetch:
        VERIFY(request->shared_resource_request());
        request->set_image_data(request->shared_resource_request()->image_data());
        return 0;
    case UpgradeFetchedPendingRequest:
        image.unregister_with_decoded_image_data_if_needed();
        abort_the_image_request(image.m_current_request);
        image.upgrade_pending_request_to_current_request();
        request->prepare_for_presentation(image);
        return 0;
    case UpgradePendingRequest:
        image.upgrade_pending_request_to_current_request();
        return 0;
    case RegisterWithDecodedImageData:
        image.register_with_decoded_image_data_if_needed();
        return 0;
    case AddFetchedImageToListOfAvailableImages: {
        auto& originating_document = as<DOM::Document>(*document);
        auto& shared_resource_request = *request->shared_resource_request();
        auto request_for_key = originating_document.shared_resource_requests().get(shared_resource_request.key());
        if (shared_resource_request.can_be_shared() && request_for_key.has_value() && request_for_key.value().ptr() == &shared_resource_request)
            originating_document.list_of_available_images().add(list_of_available_images_key(originating_document, url(), cors_setting), *request->image_data(), true);
        originating_document.prune_image_resource_caches();
        return 0;
    }
    case AddImageToListOfAvailableImages:
        image.document().list_of_available_images().add(list_of_available_images_key(as<DOM::Document>(*document), url(), cors_setting), *request->image_data(), true);
        image.document().prune_image_resource_caches();
        return 0;
    case TakeImageDataFromListOfAvailableImages:
        if (auto* entry = image.document().list_of_available_images().get(list_of_available_images_key(image.document(), url(), cors_setting))) {
            request->set_image_data(entry->image_data);
            return 1;
        }
        return 0;
    case FireLoadEvent:
        image.associated_image_request_became_completely_available(*request);
        image.dispatch_event(create_event_for_element(image, HTML::EventNames::load));
        return 0;
    case FireErrorEvent:
        image.dispatch_event(create_event_for_element(image, HTML::EventNames::error));
        return 0;
    }
    VERIFY_NOT_REACHED();
}

// NB: Aborting the image requests aborts their fetches, so nothing that the img element is fetching delays the load
//     event of its node document anymore. Our fetches are shared and keep going, so stop waiting for them here.
void HTMLImageElement::stop_delaying_the_load_event_for_aborted_requests()
{
    m_current_request->stop_waiting_for_fetch();
    if (m_pending_request)
        m_pending_request->stop_waiting_for_fetch();
    m_load_event_delayer.clear();
}

void HTMLImageElement::did_set_viewport_rect(CSSPixelRect const& viewport_rect)
{
    if (m_image_document_zoom_level.has_value() && m_image_document_zoom_level.value() != document().page().client().zoom_level())
        update_image_document_zoom();

    if (viewport_rect.size() == m_last_seen_viewport_size)
        return;
    m_last_seen_viewport_size = viewport_rect.size();
    update_dimension_attribute_source(*this);
    queue_image_task(document(), GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        DOM::RustFFI::rust_html_image_react_to_changes_in_the_environment(&self, &self.m_image_core);
    }));
}

// https://html.spec.whatwg.org/multipage/images.html#upgrade-the-pending-request-to-the-current-request
void HTMLImageElement::upgrade_pending_request_to_current_request()
{
    // 1. Set the img element's current request to the pending request.
    VERIFY(m_pending_request);

    unregister_with_decoded_image_data_if_needed();
    m_current_request = m_pending_request;
    register_with_decoded_image_data_if_needed();
    retire_lazy_load_continuation();
    CSS::record_element_replaced_content_input(*this);

    // 2. Set the img element's pending request to null.
    m_pending_request = nullptr;
}

// https://html.spec.whatwg.org/multipage/rendering.html#restart-the-animation
void HTMLImageElement::restart_the_animation()
{
    if (auto image_data = m_current_request->image_data())
        image_data->restart_animation();
}

double HTMLImageElement::rust_image_step(DOM::Node* node, DOM::RustFFI::ImageStep step, size_t string, DOM::Node* other)
{
    switch (step) {
    case DOM::RustFFI::ImageStep::SourceSizeInPixels: {
        // https://html.spec.whatwg.org/multipage/images.html#parse-a-sizes-attribute
        auto& document = node->document();
        CSS::Parser::Parser css_parser { CSS::Parser::ParsingParams { document } };
        auto source_size = css_parser.parse_as_sizes_attribute(Utf16String::from_raw(string), as_if<HTMLImageElement>(other));

        // https://html.spec.whatwg.org/multipage/images.html#source-size-2
        // When a source size has a unit relative to the viewport, it must be interpreted relative to the img element's
        // node document's viewport. Other units must be interpreted the same as in Media Queries.

        // https://drafts.csswg.org/mediaqueries/#units
        // Relative length units in media queries are based on the initial value, which means that units are never
        // based on results of declarations.
        auto const& length_resolution_context = CSS::Length::ResolutionContext::for_document(document);
        return CSS::Length::from_style_value(source_size->absolutized({ length_resolution_context }), {}).absolute_length_to_px().to_double();
    }
    case DOM::RustFFI::ImageStep::MediaMatchesTheEnvironment:
        return CSS::RustMediaList::parse(Utf16String::from_raw(string)).evaluate(node->document());
    case DOM::RustFFI::ImageStep::IsSupportedImageType:
        return is_supported_image_type(Utf16String::from_raw(string));
    case DOM::RustFFI::ImageStep::AllowsAutoSizes:
        return as<HTMLImageElement>(*node).allows_auto_sizes();
    case DOM::RustFFI::ImageStep::SetDimensionAttributeSource:
        as<HTMLImageElement>(*node).set_dimension_attribute_source(as_if<DOM::Element>(other));
        return 0;
    case DOM::RustFFI::ImageStep::DevicePixelRatio:
        if (auto window = node->document().window())
            return window->device_pixel_ratio();
        return 1.0;
    }
    VERIFY_NOT_REACHED();
}

Optional<CSSPixels> HTMLImageElement::concrete_object_size_width_if_rendered() const
{
    Layout::ForcedReadScope read { document() };
    const_cast<DOM::Document&>(document()).update_layout_if_needed_for_node(*this, DOM::UpdateLayoutReason::HTMLImageElementWidth);

    auto const* layout_node = this->layout_node(read);
    if (!layout_node || !Painting::has_committed_box(*layout_node))
        return {};

    // FIXME: Account for object-fit, which can make the concrete object size differ from the content box.
    return Painting::content_width(*layout_node);
}

bool HTMLImageElement::allows_auto_sizes() const
{
    // An img element allows auto-sizes if:
    // - its loading attribute is in the Lazy state, and
    // - its sizes attribute's value is "auto" (ASCII case-insensitive), or starts with "auto," (ASCII case-insensitive).
    if (lazy_loading_attribute() != LazyLoading::Lazy)
        return false;
    auto sizes = attribute(HTML::AttributeNames::sizes);
    if (!sizes.has_value())
        return false;
    return sizes->equals_ignoring_ascii_case(u"auto"sv)
        || (sizes->length_in_code_units() >= 5 && sizes->substring_view(0, 5).equals_ignoring_ascii_case(u"auto,"sv));
}

GC::Ptr<DecodedImageData> HTMLImageElement::decoded_image_data() const
{
    if (!m_current_request)
        return nullptr;
    return m_current_request->image_data();
}

void HTMLImageElement::decoded_image_data_did_update()
{
    // An SVG image works out its natural size again after it redraws itself or changes color scheme.
    CSS::record_element_replaced_content_input(*this);
    Painting::push_replaced_image_paint_facts(*this, *this);
}

bool HTMLImageElement::is_image_pending() const
{
    // INTEROP: Modeled on Blink's ImageIsPotentiallyAvailable: an image whose fetch is still in
    //          progress, or whose lazy load is deferred, is expected to produce image data later,
    //          so the element renders as blank space instead of its alt text while waiting.
    if (!m_current_request || m_current_request->state() == ImageRequest::State::Broken)
        return false;
    if (m_current_request->is_fetching() || m_pending_request)
        return true;
    if (has_lazy_load_resumption_steps())
        return true;
    // Every failure path of "update the image data" sets the broken state synchronously, so an
    // unavailable request on an element with a source is never final: it is either awaiting the
    // fetch, fetching, or awaiting delivery of a finished fetch's data (the successful-fetch
    // callback is deferred through a queued task, during which is_fetching() is already
    // false). A picture parent alone does not count: an img with neither attribute never runs
    // "update the image data", so it must keep rendering its alt text.
    if (m_current_request->state() == ImageRequest::State::Unavailable) {
        if (auto const& src = attribute(HTML::AttributeNames::src); src.has_value() && !src->is_empty())
            return true;
        if (has_attribute(HTML::AttributeNames::srcset))
            return true;
    }
    return false;
}

Optional<CSSPixels> HTMLImageElement::intrinsic_width() const
{
    if (!m_current_request)
        return {};

    auto density = current_pixel_density_or_default(*m_current_request);
    if (auto const& dimensions = m_current_request->preferred_density_corrected_dimensions(); dimensions.has_value())
        return CSSPixels::nearest_value_for(dimensions->width() / density);

    if (auto const& data = decoded_image_data())
        return density_correct_dimension(data->intrinsic_width(), density);
    return {};
}

Optional<CSSPixels> HTMLImageElement::intrinsic_height() const
{
    if (!m_current_request)
        return {};

    auto density = current_pixel_density_or_default(*m_current_request);
    if (auto const& dimensions = m_current_request->preferred_density_corrected_dimensions(); dimensions.has_value())
        return CSSPixels::nearest_value_for(dimensions->height() / density);

    if (auto const& data = decoded_image_data())
        return density_correct_dimension(data->intrinsic_height(), density);
    return {};
}

Optional<CSSPixelFraction> HTMLImageElement::intrinsic_aspect_ratio() const
{
    if (!m_current_request)
        return {};

    if (auto const& dimensions = m_current_request->preferred_density_corrected_dimensions(); dimensions.has_value()) {
        if (dimensions->width() > 0 && dimensions->height() > 0)
            return CSSPixelFraction(dimensions->width(), dimensions->height());
        return {};
    }

    if (auto const& data = decoded_image_data())
        return data->intrinsic_aspect_ratio();
    return {};
}

// https://w3c.github.io/paint-timing/#sec-modifications-dom
void HTMLImageElement::associated_image_request_became_completely_available(ImageRequest const& image_request)
{
    // When an Element element's associated image request has become completely available, run the algorithm to process
    // an image that finished loading passing in element and its associated image request as inputs.
    PaintTiming::process_an_image_that_finished_loading(*this, PaintTiming::image_request_info(image_request.current_url(), image_request.image_data()));
}

}
