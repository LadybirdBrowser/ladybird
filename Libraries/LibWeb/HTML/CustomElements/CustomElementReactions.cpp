/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/CustomElements/CustomElementAlgorithms.h>
#include <LibWeb/HTML/CustomElements/CustomElementDefinition.h>
#include <LibWeb/HTML/CustomElements/CustomElementReactions.h>
#include <LibWeb/HTML/HTMLFormElement.h>

namespace Web::HTML {

// NB: The exports of the Rust bindings that invoke the callbacks of callback reactions, declared on the Rust side in
//     Libraries/LibWeb/Bindings/Rust/src/html/custom_element_reactions.rs.
extern "C" {
void web_html_invoke_custom_element_callback(DOM::Element*, WebIDL::CallbackType*);
void web_html_invoke_custom_element_adopted_callback(DOM::Element*, WebIDL::CallbackType*, DOM::Document*, DOM::Document*);
void web_html_invoke_custom_element_attribute_changed_callback(DOM::Element*, WebIDL::CallbackType*, FlatPtr attribute_name, FlatPtr old_value, FlatPtr new_value, FlatPtr namespace_);
void web_html_invoke_custom_element_form_associated_callback(DOM::Element*, WebIDL::CallbackType*, DOM::Element* form);
void web_html_invoke_custom_element_form_disabled_callback(DOM::Element*, WebIDL::CallbackType*, bool is_disabled);
}

// Invokes the reaction's callback function with the reaction's arguments and "report", and callback this value set to
// the element.
static void invoke_callback_reaction(DOM::Element& element, WebIDL::CallbackType& callback, DOM::CustomElementCallbackReactionArguments const& arguments)
{
    arguments.visit(
        [&](Empty) {
            web_html_invoke_custom_element_callback(&element, &callback);
        },
        [&](DOM::CustomElementAdoptedCallbackReactionArguments const& adopted_arguments) {
            web_html_invoke_custom_element_adopted_callback(&element, &callback, adopted_arguments.old_document.ptr(), adopted_arguments.new_document.ptr());
        },
        [&](DOM::CustomElementAttributeChangedCallbackReactionArguments const& attribute_changed_arguments) {
            auto raw_identity = [](auto const& string) -> FlatPtr { return string.has_value() ? string->raw_identity() : 0; };
            web_html_invoke_custom_element_attribute_changed_callback(&element, &callback, attribute_changed_arguments.attribute_name.raw_identity(),
                raw_identity(attribute_changed_arguments.old_value), raw_identity(attribute_changed_arguments.new_value), raw_identity(attribute_changed_arguments.namespace_uri));
        },
        [&](DOM::CustomElementFormAssociatedCallbackReactionArguments const& form_associated_arguments) {
            web_html_invoke_custom_element_form_associated_callback(&element, &callback, form_associated_arguments.form.ptr());
        },
        [&](DOM::CustomElementFormDisabledCallbackReactionArguments const& form_disabled_arguments) {
            web_html_invoke_custom_element_form_disabled_callback(&element, &callback, form_disabled_arguments.is_disabled);
        });
}

template<typename ElementQueue>
static void invoke_custom_element_reactions_impl(ElementQueue& element_queue)
{
    // 1. While queue is not empty:
    while (!element_queue.is_empty()) {
        // 1. Let element be the result of dequeuing from queue.
        auto element = element_queue.take_first();
        if (!element)
            continue;

        // 2. Let reactions be element's custom element reaction queue.
        auto* reactions = element->custom_element_reaction_queue();

        // 3. Repeat until reactions is empty:
        if (!reactions)
            continue;
        while (!reactions->is_empty()) {
            // 1. Remove the first element of reactions, and let reaction be that element. Switch on reaction's type:
            auto reaction = reactions->take_first();

            reaction.visit(
                [&](DOM::CustomElementUpgradeReaction const& custom_element_upgrade_reaction) -> void {
                    // -> upgrade reaction
                    //      Upgrade element using reaction's custom element definition.
                    auto maybe_exception = Bindings::upgrade_custom_element(*element, custom_element_upgrade_reaction.custom_element_definition);
                    // If this throws an exception, catch it, and report it for reaction's custom element definition's constructor's corresponding JavaScript object's associated realm's global object.
                    if (maybe_exception.is_error())
                        Bindings::report_custom_element_upgrade_exception(*custom_element_upgrade_reaction.custom_element_definition, maybe_exception.error_value());
                },
                [&](DOM::CustomElementCallbackReaction& custom_element_callback_reaction) -> void {
                    // -> callback reaction
                    //      Invoke reaction's callback function with reaction's arguments and "report", and callback this value set to element.
                    invoke_callback_reaction(*element, *custom_element_callback_reaction.callback, custom_element_callback_reaction.arguments);
                },
                [&](DOM::CustomElementConnectedMoveCallbackReaction& connected_move_reaction) -> void {
                    // -> callback reaction with connectedMoveCallback fallback steps
                    //      If disconnectedCallback is not null, then call disconnectedCallback with no arguments.
                    if (connected_move_reaction.disconnected_callback)
                        web_html_invoke_custom_element_callback(&*element, connected_move_reaction.disconnected_callback.ptr());

                    //      If connectedCallback is not null, then call connectedCallback with no arguments.
                    if (connected_move_reaction.connected_callback)
                        web_html_invoke_custom_element_callback(&*element, connected_move_reaction.connected_callback.ptr());
                });
        }
    }
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#invoke-custom-element-reactions
void invoke_custom_element_reactions(Vector<GC::Root<DOM::Element>>& element_queue)
{
    invoke_custom_element_reactions_impl(element_queue);
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#invoke-custom-element-reactions
void invoke_custom_element_reactions(Vector<GC::Weak<DOM::Element>>& element_queue)
{
    invoke_custom_element_reactions_impl(element_queue);
}

}
