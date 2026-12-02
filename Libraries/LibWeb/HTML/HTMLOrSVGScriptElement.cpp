/*
 * Copyright (c) 2018-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, networkException <networkexception@serenityos.org>
 * Copyright (c) 2026, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <AK/Utf16StringBuilder.h>
#include <LibTextCodec/Decoder.h>
#include <LibWeb/ContentSecurityPolicy/BlockingAlgorithms.h>
#include <LibWeb/ContentSecurityPolicy/Directives/HTMLIntegration.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLOrSVGScriptElement.h>
#include <LibWeb/HTML/HTMLScriptElement.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/Fetching.h>
#include <LibWeb/HTML/Scripting/ImportMapParseResult.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/SVG/SVGScriptElement.h>
#include <LibWeb/SVG/SVGUseElement.h>
#include <LibWeb/TrustedTypes/RequireTrustedTypesForDirective.h>
#include <LibWeb/TrustedTypes/TrustedTypePolicy.h>
#include <LibWebCommon/Infra/CharacterTypes.h>
#include <LibWebCommon/Infra/Strings.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

namespace Web::HTML {

static GC::Ref<DOM::Event> create_event_for_element(DOM::Element& element, Utf16FlyString const& event_name)
{
    return DOM::Event::create(event_name, HighResolutionTime::current_high_resolution_time(relevant_global_object(element)));
}

static bool is_in_a_use_element_shadow_tree(DOM::Node const& node)
{
    for (auto const* shadow_root = as_if<DOM::ShadowRoot>(node.root()); shadow_root && shadow_root->host(); shadow_root = as_if<DOM::ShadowRoot>(shadow_root->host()->root())) {
        if (is<SVG::SVGUseElement>(*shadow_root->host()))
            return true;
    }
    return false;
}

void HTMLOrSVGScriptElement::visit_script_element_edges(GC::Cell::Visitor& visitor)
{
    m_result.visit(
        [](ResultState::Uninitialized) { },
        [](ResultState::Null) { },
        [&]<typename T>(GC::Ref<T> result) { visitor.visit(result); });
    visitor.visit(m_parser_document);
    visitor.visit(m_preparation_time_document);
}

void HTMLOrSVGScriptElement::script_element_attribute_changed(Utf16FlyString const& name)
{
    // https://html.spec.whatwg.org/multipage/scripting.html#script-processing-model:script-force-async
    // When an async attribute is added to a script element el, the user agent must set el's force async to false.
    if (name == HTML::AttributeNames::async)
        set_script_flag(DOM::RustFFI::SCRIPT_FORCE_ASYNC, false);
}

// https://www.w3.org/TR/trusted-types/#prepare-script-text
WebIDL::ExceptionOr<void> HTMLOrSVGScriptElement::prepare_script_text()
{
    auto& element = as_element();

    // 1. Let sink be "HTMLScriptElement text" if script is an HTMLScriptElement; otherwise "SVGScriptElement text".
    auto sink = is<HTMLScriptElement>(element) ? TrustedTypes::InjectionSink::HTMLScriptElement_text : TrustedTypes::InjectionSink::SVGScriptElement_text;

    // 2. If script’s script text value is not equal to its child text content,
    //    set script’s script text to the result of executing get Trusted Type compliant string, with the following arguments:
    //      TrustedScriptURL as expectedType,
    //      script’s Document’s relevant global object as global,
    //      script’s child text content attribute value as input,
    //      sink,
    //      'script' as sinkGroup.
    if (m_script_text != element.child_text_content()) {
        // INTEROP: Step 2 currently names TrustedScriptURL, but script bodies use the createScript policy callback
        //          in other engines, consistently with the script text setters.
        m_script_text = TRY(TrustedTypes::get_trusted_type_compliant_string(
            TrustedTypes::TrustedTypeName::TrustedScript,
            HTML::relevant_global_object(element.document()),
            element.child_text_content(),
            sink,
            TrustedTypes::Script.view()));
    }

    return {};
}

void HTMLOrSVGScriptElement::begin_delaying_document_load_event(DOM::Document& document)
{
    // https://html.spec.whatwg.org/multipage/scripting.html#concept-script-script
    // The user agent must delay the load event of the element's node document until the script is ready.
    m_document_load_event_delayer.emplace(document);
}

// https://html.spec.whatwg.org/multipage/scripting.html#execute-the-script-block
void HTMLOrSVGScriptElement::execute_script()
{
    auto& element = as_element();

    // 1. Let document be el's node document.
    GC::Ref<DOM::Document> document = element.document();

    // 2. If el's preparation-time document is not equal to document, then return.
    if (m_preparation_time_document.ptr() != document.ptr()) {
        dbgln_if(HTML_SCRIPT_DEBUG, "HTMLScriptElement: Refusing to run script because the preparation time document is not the same as the node document.");
        return;
    }

    // 3. Unblock rendering on el.
    element.unblock_rendering();

    // 3. If el's result is null, then fire an event named error at el, and return.
    if (m_result.has<ResultState::Null>()) {
        dbgln_if(HTML_SCRIPT_DEBUG, "HTMLScriptElement: Refusing to run script because the element's result is null.");
        element.dispatch_event(create_event_for_element(element, HTML::EventNames::error));
        return;
    }

    // 5. If el's from an external file is true, or el's type is "module", then increment document's ignore-destructive-writes counter.
    bool incremented_destructive_writes_counter = false;
    if (has_script_flag(DOM::RustFFI::SCRIPT_FROM_AN_EXTERNAL_FILE) || script_type() == ScriptType::Module) {
        document->increment_ignore_destructive_writes_counter();
        incremented_destructive_writes_counter = true;
    }

    // 5. Switch on el's type:
    // -> "classic"
    if (script_type() == ScriptType::Classic) {
        // 1. Let oldCurrentScript be the value to which document's currentScript object was most recently set.
        auto old_current_script = document->current_script();
        // 2. If el's root is not a shadow root, then set document's currentScript attribute to el. Otherwise, set it to null.
        if (!is<DOM::ShadowRoot>(element.root()))
            document->set_current_script({}, &element);
        else
            document->set_current_script({}, nullptr);

        if (has_script_flag(DOM::RustFFI::SCRIPT_FROM_AN_EXTERNAL_FILE))
            dbgln_if(HTML_SCRIPT_DEBUG, "HTMLScriptElement: Running script {}", source_attribute_value());
        else
            dbgln_if(HTML_SCRIPT_DEBUG, "HTMLScriptElement: Running inline script");

        // 3. Run the classic script given by el's result.
        (void)as<ClassicScript>(*m_result.get<GC::Ref<Script>>()).run();

        // 4. Set document's currentScript attribute to oldCurrentScript.
        document->set_current_script({}, old_current_script);
    }
    // -> "module"
    else if (script_type() == ScriptType::Module) {
        // 1. Assert: document's currentScript attribute is null.
        VERIFY(document->current_script() == nullptr);

        // 2. Run the module script given by el's result.
        (void)as<ModuleScript>(*m_result.get<GC::Ref<Script>>()).run();
    }
    // -> "importmap"
    else if (script_type() == ScriptType::ImportMap) {
        HTML::TemporaryExecutionContext execution_context { document->relevant_settings_object() };

        // 1. Register an import map given el's relevant global object and el's result.
        m_result.get<GC::Ref<ImportMapParseResult>>()->register_import_map(relevant_window(element));
    }

    // 7. Decrement the ignore-destructive-writes counter of document, if it was incremented in the earlier step.
    if (incremented_destructive_writes_counter)
        document->decrement_ignore_destructive_writes_counter();

    // 8. If el's from an external file is true, then fire an event named load at el.
    if (has_script_flag(DOM::RustFFI::SCRIPT_FROM_AN_EXTERNAL_FILE))
        element.dispatch_event(create_event_for_element(element, HTML::EventNames::load));
}

// https://html.spec.whatwg.org/multipage/scripting.html#prepare-the-script-element
ScriptFetchOptions script_element_fetch_options(DOM::Element const& element, ScriptElementFetchAttributes const& attributes)
{
    // 25. Let module script credentials mode be the CORS settings attribute credentials mode for el's crossorigin content attribute.
    auto module_script_credential_mode = cors_settings_attribute_credentials_mode(attributes.crossorigin);

    // 26. Let cryptographic nonce be el's [[CryptographicNonce]] internal slot's value.
    // AD-HOC: A script element that is not nonceable gets no nonce. Content Security Policy only checks this for inline
    //         scripts, which lets dangling markup take the nonce of a following element to load an external script.
    auto cryptographic_nonce = ContentSecurityPolicy::Directives::is_element_nonceable(element) == ContentSecurityPolicy::Directives::Nonceable::Yes
        ? attributes.cryptographic_nonce
        : Utf16String {};

    // 27. If el has an integrity attribute, then let integrity metadata be that attribute's value.
    //     Otherwise, let integrity metadata be the empty string.
    auto integrity_metadata = attributes.integrity.value_or({});

    // 28. Let referrer policy be the current state of el's referrerpolicy content attribute.
    auto referrer_policy = attributes.referrer_policy;

    // 29. Let fetch priority be the current state of el's fetchpriority content attribute.
    auto fetch_priority = attributes.fetch_priority;

    // 30. Let parser metadata be "parser-inserted" if el is parser-inserted, and "not-parser-inserted" otherwise.
    auto parser_metadata = attributes.parser_inserted
        ? Fetch::Infrastructure::Request::ParserMetadata::ParserInserted
        : Fetch::Infrastructure::Request::ParserMetadata::NotParserInserted;

    // 31. Let options be a script fetch options whose cryptographic nonce is cryptographic nonce,
    //     integrity metadata is integrity metadata, parser metadata is parser metadata,
    //     credentials mode is module script credentials mode, referrer policy is referrer policy,
    //     and fetch priority is fetch priority.
    return {
        .cryptographic_nonce = move(cryptographic_nonce),
        .integrity_metadata = move(integrity_metadata),
        .parser_metadata = parser_metadata,
        .credentials_mode = module_script_credential_mode,
        .referrer_policy = referrer_policy,
        .fetch_priority = fetch_priority,
    };
}

// https://w3c.github.io/trusted-types/dist/spec/#slot-value-verification
// https://html.spec.whatwg.org/multipage/scripting.html#prepare-a-script
void HTMLOrSVGScriptElement::prepare_script()
{
    DOM::RustFFI::rust_prepare_script(&as_element(), &m_script_core, m_parser_document.ptr());
}

bool HTMLOrSVGScriptElement::rust_script_step(DOM::Node* node, DOM::RustFFI::ScriptStep step, DOM::Node* other, size_t string)
{
    using Step = DOM::RustFFI::ScriptStep;
    auto& element = as<DOM::Element>(*node);
    auto& self = as<HTMLOrSVGScriptElement>(element);
    switch (step) {
    case Step::IsInAUseElementShadowTree:
        return is_in_a_use_element_shadow_tree(element);
    case Step::SetParserDocument:
        self.m_parser_document = as_if<DOM::Document>(other);
        return false;
    case Step::PrepareScriptText:
        return !self.prepare_script_text().is_exception();
    case Step::ScriptTextIsEmpty:
        return self.m_script_text.is_empty();
    case Step::HasSourceAttribute:
        return self.has_source_attribute();
    case Step::IsJavaScriptMimeTypeEssenceMatch:
        return MimeSniff::is_javascript_mime_type_essence_match(Utf16String::from_raw(string));
    case Step::IsJavaScriptMimeTypeEssenceMatchOnceStripped:
        return MimeSniff::is_javascript_mime_type_essence_match(Utf16String::from_raw(string).trim(Infra::ASCII_WHITESPACE));
    case Step::SetPreparationTimeDocument:
        self.m_preparation_time_document = as<DOM::Document>(other);
        return false;
    case Step::IsScriptingDisabled:
        return element.is_scripting_disabled();
    case Step::InlineBehaviorIsBlockedByContentSecurityPolicy:
        return ContentSecurityPolicy::should_elements_inline_type_behavior_be_blocked_by_content_security_policy(element, ContentSecurityPolicy::Directives::Directive::InlineType::Script, self.m_script_text.utf16_view()) == ContentSecurityPolicy::Directives::Directive::Result::Blocked;
    case Step::QueueErrorEventTask:
        element.queue_an_element_task(HTML::Task::Source::DOMManipulation, GC::create_function(GC::Heap::the(), GC::captures(element), [](auto& element) {
            element.dispatch_event(create_event_for_element(element, HTML::EventNames::error));
        }));
        return false;
    case Step::SourceAttributeIsEmpty:
        return self.source_attribute_value().is_empty();
    case Step::FetchExternalScript:
        return self.fetch_external_script();
    case Step::CreateInlineClassicScript: {
        // 1. Let script be the result of creating a classic script using source text, settings object, base URL, and options.
        auto& document = element.document();
        auto script = ClassicScript::create(document.url().to_byte_string(), self.m_script_text, document.relevant_settings_object(), document.base_url(), self.m_source_line_number, ClassicScript::MutedErrors::No, ScriptRegistry::IsInlineSource::Yes);
        script->set_fetch_options(self.prepare_script_fetch_options());

        // 2. Mark as ready el given script.
        self.mark_as_ready(Result(move(script)));
        return false;
    }
    case Step::FetchInlineModuleScriptGraph:
        self.fetch_inline_module_script();
        return false;
    case Step::CreateImportMapParseResult: {
        // 1. Let result be the result of creating an import map parse result given source text and base URL.
        auto result = ImportMapParseResult::parse(HTML::relevant_realm(element), self.m_script_text.utf16_view(), element.document().base_url());

        // 2. Mark as ready el given result.
        self.mark_as_ready(Result(move(result)));
        return false;
    }
    case Step::AppendToScriptsThatWillExecuteAsSoonAsPossible:
        self.m_preparation_time_document->scripts_to_execute_as_soon_as_possible().append(element);
        return false;
    case Step::AppendToScriptsThatWillExecuteInOrderAsSoonAsPossible:
        self.m_preparation_time_document->scripts_to_execute_in_order_as_soon_as_possible().append(element);
        return false;
    case Step::AppendToScriptsThatWillExecuteWhenParsingHasFinished:
        self.m_parser_document->add_script_to_execute_when_parsing_has_finished({}, self);
        return false;
    case Step::SetPendingParsingBlockingScript:
        self.m_parser_document->set_pending_parsing_blocking_script(&self);
        return false;
    case Step::BlockRendering:
        element.block_rendering();
        return false;
    case Step::ResultIsUninitialized:
        return self.m_result.has<ResultState::Uninitialized>();
    case Step::ParserDocumentHasAStyleSheetThatIsBlockingScripts:
        return self.m_parser_document->has_a_style_sheet_that_is_blocking_scripts();
    case Step::ExecuteScript:
        self.execute_script();
        return false;
    }
    VERIFY_NOT_REACHED();
}

// https://html.spec.whatwg.org/multipage/scripting.html#prepare-the-script-element
ScriptFetchOptions HTMLOrSVGScriptElement::prepare_script_fetch_options()
{
    // 25-31. Let options be a script fetch options for el.
    auto options = script_element_fetch_options(as_element(), fetch_attributes());
    return options;
}

// https://html.spec.whatwg.org/multipage/scripting.html#prepare-the-script-element
bool HTMLOrSVGScriptElement::fetch_external_script()
{
    auto& element = as_element();

    // 23. If el has a charset attribute, then let encoding be the result of getting an encoding from the value of the charset attribute.
    //     If el does not have a charset attribute, or if getting an encoding failed, then let encoding be el's node document's the encoding.
    Optional<Utf16String> encoding;

    if (auto charset_attribute = charset_attribute_value(); charset_attribute.has_value()) {
        auto charset = TextCodec::get_standardized_encoding(*charset_attribute);
        if (charset.has_value())
            encoding = Utf16String::from_ascii_without_validation(charset->bytes());
    }

    if (!encoding.has_value()) {
        encoding = element.document().encoding_or_default();
    }

    VERIFY(encoding.has_value());

    auto fetch_attributes = this->fetch_attributes();

    // 24. Let classic script CORS setting be the current state of el's crossorigin content attribute.
    auto classic_script_cors_setting = fetch_attributes.crossorigin;

    // 25-31. Let options be a script fetch options for el.
    auto options = script_element_fetch_options(element, fetch_attributes);

    // 32. Let settings object be el's node document's relevant settings object.
    auto& settings_object = element.document().relevant_settings_object();

    // 33. If el has a src content attribute, then:
    // 2. Let src be the value of el's src attribute.
    auto src = source_attribute_value();

    // 5. Let url be the result of encoding-parsing a URL given src, relative to el's node document.
    auto url = element.document().encoding_parse_url(src);

    // 6. If url is failure, then queue an element task on the DOM manipulation task source given el to fire an event named error at el, and return.
    if (!url.has_value())
        return false;

    // 7. If el is potentially render-blocking, then block rendering on el.
    if (element.is_potentially_render_blocking()) {
        element.block_rendering();
    }

    // 8. Set el's delaying the load event to true.
    begin_delaying_document_load_event(*m_preparation_time_document);

    // 9. If el is currently render-blocking, then set options's render-blocking to true.
    if (element.document().is_render_blocking_element(element))
        options.render_blocking = true;

    // 10. Let onComplete given result be the following steps:
    OnFetchScriptComplete on_complete = create_on_fetch_script_complete(element.heap(), GC::captures(element), [](DOM::Element& element, GC::Ptr<Script> result) {
        auto& self = as<HTMLOrSVGScriptElement>(element);

        // 1. Mark as ready el given result.
        if (result)
            self.mark_as_ready(Result { *result });
        else
            self.mark_as_ready(ResultState::Null {});
    });

    // 11. Switch on el's type:
    // -> "classic"
    if (script_type() == ScriptType::Classic) {
        // Fetch a classic script given url, settings object, options, classic script CORS setting, encoding, and onComplete.
        fetch_classic_script(relevant_realm(element), *url, settings_object, move(options), classic_script_cors_setting, encoding.release_value(), on_complete);
    }
    // -> "module"
    else if (script_type() == ScriptType::Module) {
        // If el does not have an integrity attribute, then set options's integrity metadata to the result of resolving a module integrity metadata with url and settings object.
        if (!fetch_attributes.integrity.has_value())
            options.integrity_metadata = resolve_a_module_integrity_metadata(*url, settings_object);

        // AD-HOC: Queue an element task on the networking task source to run the onComplete steps
        // This resolves an edge case where mark_as_ready() can execute before we set
        // m_steps_to_run_when_the_result_is_ready
        // See https://github.com/whatwg/html/issues/12073
        auto on_complete = create_on_fetch_script_complete(element.heap(), GC::captures(element), [](DOM::Element& element, GC::Ptr<Script> result) {
            element.queue_an_element_task(Task::Source::Networking, GC::create_function(GC::Heap::the(), GC::captures(element, result), [](DOM::Element& element, GC::Ptr<Script>& result) {
                auto& self = as<HTMLOrSVGScriptElement>(element);
                if (!result)
                    self.mark_as_ready(ResultState::Null {});
                else
                    self.mark_as_ready(Result(*result));
            }));
        });

        // Fetch an external module script graph given url, settings object, options, and onComplete.
        fetch_external_module_script_graph(HTML::relevant_realm(element), *url, settings_object, options, on_complete);
    }
    return true;
}

// https://html.spec.whatwg.org/multipage/scripting.html#prepare-the-script-element
void HTMLOrSVGScriptElement::fetch_inline_module_script()
{
    auto& element = as_element();
    auto options = prepare_script_fetch_options();

    // 34. If el does not have a src content attribute:
    // -> "module"
    // 1. Set el's delaying the load event to true.
    begin_delaying_document_load_event(*m_preparation_time_document);

    // 2. If el is potentially render-blocking:
    if (element.is_potentially_render_blocking()) {
        // 1. Block rendering on el.
        element.block_rendering();
        // 2. Set options's render-blocking to true.
        options.render_blocking = true;
    }

    auto steps = create_on_fetch_script_complete(element.heap(), GC::captures(element), [](DOM::Element& element, GC::Ptr<Script> result) {
        // 1. Queue an element task on the networking task source given el to perform the following steps:
        element.queue_an_element_task(Task::Source::Networking, GC::create_function(GC::Heap::the(), GC::captures(element, result), [](DOM::Element& element, GC::Ptr<Script>& result) {
            auto& self = as<HTMLOrSVGScriptElement>(element);

            // 1. Mark as ready el given result.
            if (!result)
                self.mark_as_ready(ResultState::Null {});
            else
                self.mark_as_ready(Result(*result));
        }));
    });

    // 3. Fetch an inline module script graph, given source text, base URL, settings object, options, and with the following steps given result:
    HTML::fetch_inline_module_script_graph(HTML::relevant_realm(element), element.document().url().to_byte_string(), m_script_text.utf16_view(), element.document().base_url(), element.document().relevant_settings_object(), options, m_source_line_number, steps);
}

void HTMLOrSVGScriptElement::set_script_text_from_parser()
{
    // https://w3c.github.io/trusted-types/dist/spec/#setting-slot-values-from-parser
    // NOTE: The above algorithm doesn’t account for the case when the script element’s content is changed mid-parse.
    //       Implementors must ensure they protect against this case.
    //       See https://github.com/w3c/trusted-types/issues/507.
    if (m_children_changed_by_api)
        return;

    m_script_text = as_element().child_text_content();
}

void HTMLOrSVGScriptElement::ParserChildrenChangeScope::begin_changing_children(DOM::Element& element)
{
    m_script_element = as_if<HTMLOrSVGScriptElement>(element);
    if (m_script_element)
        m_was_changing_children = exchange(m_script_element->m_parser_is_changing_children, true);
}

// https://html.spec.whatwg.org/multipage/scripting.html#script-processing-model:children-changed-steps
void HTMLOrSVGScriptElement::script_element_children_changed(DOM::Node::ChildrenChangedMetadata const& metadata)
{
    if (!exchange(m_parser_is_changing_children, false))
        m_children_changed_by_api = true;

    // AD-HOC: Avoid running script on child removal, matching the behaviour of other browsers.
    //         We also do not run script on child mutation, matching the behaviour of chromium and webkit.
    //         See: https://github.com/whatwg/html/issues/12279
    if (metadata.type != DOM::Node::ChildrenChangedMetadata::Type::Inserted)
        return;

    // 1. If the script element is not connected, then return.
    if (!as_element().is_connected())
        return;

    // 2. Run the script HTML element post-connection steps, given the script element.
    script_element_post_connection();
}

// https://html.spec.whatwg.org/multipage/scripting.html#script-processing-model:html-element-post-connection-steps
void HTMLOrSVGScriptElement::script_element_post_connection()
{
    // 1. If insertedNode is parser-inserted, then return.
    if (is_parser_inserted())
        return;

    // 2. Prepare the script element given insertedNode.
    prepare_script();
}

// https://html.spec.whatwg.org/multipage/scripting.html#mark-as-ready
void HTMLOrSVGScriptElement::mark_as_ready(Result result)
{
    // 1. Set el's result to result.
    m_result = move(result);

    // 2. If el's steps to run when the result is ready are not null, then run them.
    // 3. Set el's steps to run when the result is ready to null.
    switch (exchange(m_script_core.steps_to_run_when_the_result_is_ready, DOM::RustFFI::SCRIPT_READY_STEPS_NONE)) {
    case DOM::RustFFI::SCRIPT_READY_STEPS_NONE:
        break;
    case DOM::RustFFI::SCRIPT_READY_STEPS_EXECUTE_AS_SOON_AS_POSSIBLE:
        // 1. Execute the script element el.
        execute_script();

        // 2. Remove el from scripts.
        m_preparation_time_document->scripts_to_execute_as_soon_as_possible().remove_first_matching([this](auto& entry) {
            return entry.ptr() == &as_element();
        });
        break;
    case DOM::RustFFI::SCRIPT_READY_STEPS_EXECUTE_IN_ORDER_AS_SOON_AS_POSSIBLE: {
        auto& scripts = m_preparation_time_document->scripts_to_execute_in_order_as_soon_as_possible();
        // 1. If scripts[0] is not el, then abort these steps.
        if (scripts[0].ptr() != &as_element())
            break;

        // 2. While scripts is not empty, and scripts[0]'s result is not "uninitialized":
        while (!scripts.is_empty() && !as<HTMLOrSVGScriptElement>(*scripts[0]).m_result.has<ResultState::Uninitialized>()) {
            // 1. Execute the script element scripts[0].
            as<HTMLOrSVGScriptElement>(*scripts[0]).execute_script();

            // 2. Remove scripts[0].
            scripts.take_first();
        }
        break;
    }
    case DOM::RustFFI::SCRIPT_READY_STEPS_SET_READY_TO_BE_PARSER_EXECUTED:
        // set el's ready to be parser-executed to true. (The parser will handle executing the script.)
        set_script_flag(DOM::RustFFI::SCRIPT_READY_TO_BE_PARSER_EXECUTED, true);
        break;
    default:
        VERIFY_NOT_REACHED();
    }

    // 4. Set el's delaying the load event to false.
    m_document_load_event_delayer.clear();

    if (m_preparation_time_document)
        m_preparation_time_document->schedule_html_parser_end_check();
}

// https://html.spec.whatwg.org/multipage/scripting.html#script-processing-model:concept-node-clone-ext
void HTMLOrSVGScriptElement::script_element_cloned(HTMLOrSVGScriptElement& copy) const
{
    // The cloning steps for script elements given node, copy, and subtree are to set copy's already started to node's already started.
    copy.set_script_flag(DOM::RustFFI::SCRIPT_ALREADY_STARTED, has_script_flag(DOM::RustFFI::SCRIPT_ALREADY_STARTED));
}

}

namespace Web::DOM {

template<>
HTML::HTMLOrSVGScriptElement* Node::fast_as<HTML::HTMLOrSVGScriptElement>()
{
    if (auto* html_script_element = as_if<HTML::HTMLScriptElement>(*this))
        return html_script_element;
    if (auto* svg_script_element = as_if<SVG::SVGScriptElement>(*this))
        return svg_script_element;
    return nullptr;
}

template<>
HTML::HTMLOrSVGScriptElement const* Node::fast_as<HTML::HTMLOrSVGScriptElement>() const
{
    return const_cast<Node&>(*this).fast_as<HTML::HTMLOrSVGScriptElement>();
}

}
