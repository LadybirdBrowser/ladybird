/*
 * Copyright (c) 2023, Kenneth Myhra <kennethmyhra@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/FileAPI/File.h>
#include <LibWeb/HTML/FormControlInfrastructure.h>
#include <LibWeb/HTML/FormDataEvent.h>
#include <LibWeb/HTML/HTMLFormControlsCollection.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/RadioButtonGroupRegistry.h>
#include <LibWeb/HTML/RadioNodeList.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/XHR/FormData.h>

namespace Web::HTML {

extern "C" {

// Called by Bindings/Rust/src/html/html_form_element.rs.
void web_html_form_element_submittable_elements(JSObject* form, void* elements, void (*on_element)(void*, DOM::Element*));

// Defined in Bindings/Rust/src/html/form_submission.rs.
void web_html_entry_list_append_entry(void* list, XHR::FormDataEntryABI entry);
void web_html_entry_list_take(void* list, void* context, void (*on_entry)(void*, XHR::FormDataEntryABI));
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#constructing-the-form-data-set
void fire_formdata_event(HTMLFormElement& form, XHR::FormData& form_data)
{
    // 7. Fire an event named formdata at form using FormDataEvent, with the formData attribute initialized to form data
    //    and the bubbles attribute initialized to true.
    auto form_data_event = create_form_data_event(relevant_realm(form), HTML::EventNames::formdata, { .bubbles = true }, form_data);
    form.dispatch_event(form_data_event);
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#face-submission-value
// NB: The entries of a submission value that is a list of entries are appended to entry_list here.
DOM::RustFFI::FaceSubmissionValue face_submission_value(HTMLElement const& element, void* entry_list)
{
    using Kind = DOM::RustFFI::FaceSubmissionValueKind;
    DOM::RustFFI::FaceSubmissionValue result { .kind = Kind::Null, .file = nullptr, .string = 0 };
    element.face_submission_value().visit(
        [&](GC::Ref<FileAPI::File> file) {
            result.kind = Kind::File;
            result.file = file.ptr();
        },
        [&](Utf16String const& string) {
            result.kind = Kind::String;
            result.string = Utf16String { string }.into_raw();
        },
        [&](GC::RootVector<XHR::FormDataEntry> const& entries) {
            result.kind = Kind::Entries;
            for (auto const& entry : entries)
                web_html_entry_list_append_entry(entry_list, XHR::form_data_entry_to_abi(entry));
        },
        [](Empty) { });
    return result;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-form-submit
DOM::RustFFI::ChosenNavigable choose_a_navigable_for_form(HTMLFormElement& form, DOM::Document& form_document, size_t form_target, void const* rust_url)
{
    URL::URL parsed_action;
    URL::URL::set_from_rust_callback(&parsed_action, static_cast<URL::FFI::RustUrl const*>(rust_url));
    Optional<Utf16String> form_target_string;
    if (form_target)
        form_target_string = Utf16String::from_raw(form_target);

    // 20. Let target be the result of getting an element's target given submitter's form owner and formTarget.
    auto target = form.get_an_elements_target(move(form_target_string));

    // 21. Let noopener be the result of getting an element's noopener with form, parsed action, and target.
    auto no_opener = form.get_an_elements_noopener(parsed_action, target);

    // 22. Let targetNavigable be the first return value of applying the rules for choosing a navigable given target,
    //     form's node navigable, and noopener.
    auto target_navigable = form_document.navigable()->choose_a_navigable(target, no_opener).navigable;
    if (!target_navigable)
        return { .navigable = nullptr, .active_document_is_form_document = false };
    return { .navigable = target_navigable.ptr(), .active_document_is_form_document = target_navigable->active_document_is(form_document) };
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#plan-to-navigate
// NB: libweb_rust takes the other steps, see Rust/src/html/form_submission.rs.
u64 plan_form_navigation(HTMLFormElement& form, DOM::RustFFI::FormNavigation const& navigation, HTMLElement& submitter_element)
{
    URL::URL url;
    URL::URL::set_from_rust_callback(&url, static_cast<URL::FFI::RustUrl const*>(navigation.url));
    GC::Ref target_navigable = *static_cast<Navigable*>(navigation.target_navigable);
    GC::Ref submitter = submitter_element;
    auto history_handling = navigation.replace ? NavigationHistoryBehavior::Replace : NavigationHistoryBehavior::Auto;
    auto referrer_policy = navigation.no_referrer ? ReferrerPolicy::ReferrerPolicy::NoReferrer : ReferrerPolicy::ReferrerPolicy::EmptyString;
    auto user_involvement = static_cast<UserNavigationInvolvement>(navigation.user_involvement);

    DocumentResource post_resource = Empty {};
    if (auto const* resource = navigation.post_resource) {
        Vector<POSTResource::Directive> directives;
        if (resource->boundary)
            directives.empend("boundary"_utf16, Utf16String::from_raw(resource->boundary));
        post_resource = POSTResource {
            .request_body = MUST(ByteBuffer::copy(ReadonlyBytes { resource->request_body, resource->request_body_length })),
            .request_content_type = static_cast<POSTResource::RequestContentType>(resource->request_content_type),
            .request_content_type_directives = move(directives),
        };
    }

    GC::RootVector<XHR::FormDataEntry> entry_list;
    web_html_entry_list_take(navigation.entry_list, &entry_list, [](void* context, XHR::FormDataEntryABI entry) {
        static_cast<GC::RootVector<XHR::FormDataEntry>*>(context)->append(XHR::form_data_entry_from_abi(entry));
    });

    // AD-HOC: Cancel the target navigable's queued javascript: URL navigations so that this navigation takes precedence
    //         over them, as Chrome and Firefox do. See https://github.com/whatwg/html/issues/12120 and
    //         https://github.com/whatwg/html/issues/12607.
    if (url.scheme() != "javascript"sv) {
        if (auto* local_target_navigable = as_if<LocalNavigable>(*target_navigable))
            local_target_navigable->cancel_queued_javascript_url_navigations();
    }

    // 4. Queue an element task on the DOM manipulation task source given the form element and the following steps:
    auto task_id = form.queue_an_element_task(Task::Source::DOMManipulation, GC::create_function(GC::Heap::the(), GC::captures(form, url, move(post_resource), move(static_cast<Vector<XHR::FormDataEntry>&>(entry_list)), target_navigable, history_handling, referrer_policy, user_involvement, submitter), [](auto& self, auto& url, auto& post_resource, auto& entry_list, auto& target_navigable, auto& history_handling, auto& referrer_policy, auto& user_involvement, auto& submitter) {
        // 1. Set the form's planned navigation to null.
        DOM::RustFFI::rust_html_form_set_planned_navigation(&self, 0);

        // 2. Navigate targetNavigable to url using the form element's node document, with historyHandling set to historyHandling,
        //    userInvolvement set to userInvolvement, sourceElement set to submitter, referrerPolicy set to referrerPolicy,
        //    documentResource set to postResource, and formDataEntryList set to entry list.
        MUST(target_navigable->navigate({ .url = url, .source_document = self.document(), .document_resource = post_resource, .response = nullptr, .exceptions_enabled = false, .history_handling = history_handling, .form_data_entry_list = GC::RootVector<XHR::FormDataEntry> { move(entry_list) }, .referrer_policy = referrer_policy, .user_involvement = user_involvement, .source_element = submitter }));
    }));
    return task_id.value();
}

RadioButtonGroupRegistry& ensure_radio_button_group_registry(HTMLFormElement& form)
{
    if (auto* registry = DOM::RustFFI::rust_html_form_radio_button_group_registry(&form))
        return *static_cast<RadioButtonGroupRegistry*>(registry);
    auto registry = GC::Heap::the().allocate<RadioButtonGroupRegistry>();
    DOM::RustFFI::rust_html_form_set_radio_button_group_registry(&form, registry.ptr());
    return *registry;
}

// https://html.spec.whatwg.org/multipage/forms.html#category-submit
GC::RootVector<GC::Ref<DOM::Element>> form_submittable_elements(HTMLFormElement const& form)
{
    GC::RootVector<GC::Ref<DOM::Element>> submittable_elements;
    for (auto const& node : form_associated_elements_in_tree_order(form)) {
        auto& element = as<HTMLElement>(*node);
        if (element.is_submittable())
            submittable_elements.append(element);
    }
    return submittable_elements;
}

bool form_has_invalid_associated_element(HTMLFormElement const& form)
{
    for (auto const& node : form_associated_elements_in_tree_order(form)) {
        auto const& element = as<HTMLElement>(*node);
        if (element.is_candidate_for_constraint_validation() && !element.satisfies_its_constraints())
            return true;
    }
    return false;
}

// https://html.spec.whatwg.org/multipage/forms.html#dom-form-nameditem
// NB: libweb_rust finds the candidates and keeps the past names map, see Rust/src/html/form.rs, and this builds the live
//     RadioNodeList of step 4 where there is more than one.
Variant<Empty, GC::Ref<DOM::Node>, GC::Ref<RadioNodeList>> form_named_item_or_radio_node_list(HTMLFormElement const& form, Utf16FlyString const& name)
{
    u8 many = 0;
    if (auto const* node = DOM::RustFFI::rust_html_form_named_item(&form, name.raw_identity(), &many))
        return GC::Ref { const_cast<DOM::Node&>(*node) };
    if (!many)
        return Empty {};
    bool images = many == 2;
    auto& root = as<DOM::ParentNode>(const_cast<HTMLFormElement&>(form).root());
    auto filter = GC::create_function(GC::Heap::the(), GC::captures(form, name, images), [](HTMLFormElement const& form, Utf16FlyString const& name, bool images, DOM::Node const& node) {
        return DOM::RustFFI::rust_html_form_is_named_item_candidate(&form, &node, name.raw_identity(), images);
    });
    if (images)
        return RadioNodeList::create(root, DOM::LiveNodeList::Scope::Descendants, filter);
    return RadioNodeList::create(root, DOM::LiveNodeList::Scope::Descendants, filter, DOM::LiveNodeList::Kind::FormControls);
}

GC::Ref<HTMLFormControlsCollection> create_form_controls_collection(HTMLFormElement& form)
{
    // The elements IDL attribute must return an HTMLFormControlsCollection rooted at the form element's root, whose
    // filter matches listed elements whose form owner is the form element, with the exception of input elements whose
    // type attribute is in the Image Button state, which must, for historical reasons, be excluded from this particular
    // collection.
    auto& root = as<DOM::ParentNode>(form.root());
    return HTMLFormControlsCollection::create(root, DOM::HTMLCollection::Scope::Descendants, form, GC::create_function(GC::Heap::the(), GC::captures(form), [](HTMLFormElement const& form, DOM::Element const& element) {
        return DOM::RustFFI::rust_html_form_is_form_control(&form, &element);
    }));
}

void web_html_form_element_submittable_elements(JSObject* form, void* elements, void (*on_element)(void*, DOM::Element*))
{
    auto& form_element = as<HTMLFormElement>(*Bindings::wrappable_impl_from(JS::HostABI::object_from_abi(form)));
    for (auto& element : form_submittable_elements(form_element))
        on_element(elements, element.ptr());
}

}
