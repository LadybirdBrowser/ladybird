/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The HTML parser, https://html.spec.whatwg.org/multipage/parsing.html
//!
//! This keeps the state of a parser, its tokenizer and its tree construction stage, and runs the steps that decide
//! when tree construction runs: those around the scripts it reaches, the ones that change the encoding and the ones
//! that abort it. A parser is a cell that Rust lays out and allocates, and that C++ names HTML::HTMLParser.
//!
//! Running a script can run the parser again, through document.write() or document.close(), or abort it. So every
//! field of the state is a `Cell`, the tokenizer and the tree construction stage are only borrowed for as long as no
//! call into C++ is made, and the functions here take `&self`.

use crate::bindings_hooks::microtask_hooks;
use crate::css::style::non_author_sheets::record_non_author_sheets;
use crate::css::style::sheet_input::host_of;
use crate::dom::entry_node::EntryNode;
use crate::dom::shadow_root::AttachShadowRootOptions;
use crate::dom::shadow_root::attach_a_shadow_root;
use crate::dom::shadow_root::core_of;
use crate::dom::slots::SHADOW_ROOT_AVAILABLE_TO_ELEMENT_INTERNALS;
use crate::dom::slots::SHADOW_ROOT_DECLARATIVE;
use crate::dom::slots::SHADOW_ROOT_KEEP_CUSTOM_ELEMENT_REGISTRY_NULL;
use crate::dom::slots::SLOT_ASSIGNMENT_MANUAL;
use crate::dom::slots::SLOT_ASSIGNMENT_NAMED;
use crate::html::custom_element_registry::CustomElementRegistry;
use crate::html::navigable_container::node_navigable;
use core::cell::Cell;
use core::cell::OnceCell;
use core::cell::UnsafeCell;
use core::ptr::NonNull;

use ak::Utf16StringUnits;
use ak::Utf16View;
use encoding_rs::Encoding;
use libcore_rust::core_event_loop::CoreEventLoop;
use libgc_api::CellPointer;
use libgc_api::ForeignCellRoot;
use libgc_api::Trace;
use libgc_api::Visitor;
use libgc_api::capi::CellTypeInfo;
use libgc_api::cell::RustCell;
use libgc_api::cell::type_info_of;
use libweb_html_tokenizer::RustFfiTokenizerHandle;
use libweb_html_tokenizer::code_units::CodeUnits;
use libweb_html_tokenizer::code_units::RustFfiHtmlUtf16View;
use libweb_html_tokenizer::parser::APPEND_CHILD_OFFSET;
use libweb_html_tokenizer::parser::AdjustedInsertionLocation;
use libweb_html_tokenizer::parser::DeclarativeShadowRootInit;
use libweb_html_tokenizer::parser::ElementForToken;
use libweb_html_tokenizer::parser::FragmentToParse;
use libweb_html_tokenizer::parser::HostParser;
use libweb_html_tokenizer::parser::QuirksMode;
use libweb_html_tokenizer::parser::RunResult;
use libweb_html_tokenizer::parser::RustFfiHtmlAttributeNamespace;
use libweb_html_tokenizer::parser::RustFfiHtmlNamespace;
use libweb_html_tokenizer::parser::RustFfiHtmlShadowRootMode;
use libweb_html_tokenizer::parser::RustFfiHtmlSlotAssignmentMode;
use libweb_html_tokenizer::parser::SanitizerAction as TreeSanitizerAction;
use libweb_html_tokenizer::parser::TreeAttribute;
use libweb_html_tokenizer::parser::TreeConstruction;
use libweb_html_tokenizer::parser::TreeHost;
use libweb_html_tokenizer::parser::TreeNode;
use libweb_html_tokenizer::parser::TreeText;
use libweb_html_tokenizer::token::HtmlName;
use libweb_html_tokenizer::tokenizer::HtmlTokenizer;
use libweb_html_tokenizer::tokenizer::State;
use smallvec::SmallVec;

use crate::css::style::environment_changes::document_mode_changed;
use crate::dom::adopt::adopt;
use crate::dom::attributes::ParserAttribute;
use crate::dom::attributes::append_an_attribute_with_interned_name;
use crate::dom::attributes::can_batch_parser_attributes;
use crate::dom::attributes::release_qualified_name;
use crate::dom::attributes::reserve_attributes;
use crate::dom::attributes::synchronize_attribute;
use crate::dom::attributes::{append_initial_attributes, drop_shared_element_data, shared_element_data};
use crate::dom::character_data::replace_data;
use crate::dom::element_core::ELEMENT_STATE_OPEN_IN_PARSER;
use crate::dom::element_factory::ElementRegistry;
use crate::dom::element_factory::create_an_element;
use crate::dom::element_factory::create_body_element;
use crate::dom::element_factory::with_qualified_name;
use crate::dom::hooks;
use crate::dom::insert::insert;
use crate::dom::insert::parser_insert;
use crate::dom::insert::push_children;
use crate::dom::node::Node;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::DOCUMENT_IS_HTML_DOCUMENT;
use crate::dom::node_core::DocumentLifecycleFlag;
use crate::dom::node_core::DocumentLoadingFlag;
use crate::dom::node_core::DocumentReadyState;
use crate::dom::node_core::NodeType;
use crate::dom::node_objects;
use crate::dom::node_objects::create_document_fragment;
use crate::dom::node_objects::create_text;
use crate::dom::node_ref::NodeRef;
use crate::dom::pre_insert::ChildrenToExclude;
use crate::dom::pre_insert::PreInsertValidity;
use crate::dom::pre_insert::ensure_pre_insert_validity_of;
use crate::dom::pre_insert::pre_insert;
use crate::dom::qualified_name;
use crate::dom::remove::remove;
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::strings::FlyStringField;
use crate::dom::strings::units_contain_ascii;
use crate::dom::strings::units_equal_ascii;
use crate::dom::trace::WrappableMember;
use crate::dom::tree_version::bump_dom_tree_version;
use crate::encoding_detection::extract_character_encoding_from_meta_element;
use crate::encoding_detection::standardized_encoding;
use crate::encoding_sniffing::EncodingConfidence;
use crate::encoding_sniffing::sniff_encoding_of_document;
use crate::html::custom_element_reactions::pop_element_queue_and_invoke_reactions;
use crate::html::custom_element_reactions::push_element_queue;
use crate::html::custom_element_registry::look_up_a_custom_element_definition;
use crate::html::custom_element_registry::set_custom_element_registry;
use crate::html::custom_element_registry::set_keep_custom_element_registry_null;
use crate::html::form_controls::is_resettable;
use crate::html::form_controls::reset_algorithm;
use crate::html::form_owner::associate_with_parser_form;
use crate::html::form_owner::is_form_associated_custom_element;
use crate::html::form_owner::is_form_associated_element;
use crate::html::form_owner::is_listed;
use crate::html::fragment_fast_path;
use crate::html::fragment_fast_path::newline_then_spaces_length;
use crate::html::fragment_fast_path::newline_then_spaces_string;
use crate::html::fragment_scrolling::schedule_text_fragment_search_after_parser_progress;
use crate::html::html_element::the_html_element;
use crate::html::link;
use crate::html::media_data;
use crate::html::navigable_container::url_matches_about_srcdoc;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::presentational_hints::has_attribute;
use crate::html::sanitizer_configuration::SanitizerAction;
use crate::html::sanitizer_configuration::SanitizerConfiguration;
use crate::html::sanitizer_configuration::sanitizer_action_for_element_name;
use crate::html::sanitizer_configuration::sanitizer_config_allows_attribute;
use crate::html::sanitizer_configuration::sanitizer_config_allows_comments;
use crate::html::sanitizer_configuration::sanitizer_config_allows_processing_instruction_target;
use crate::html::script;
use crate::html::script::with_parser_changing_children;
use crate::html::selected_content::maybe_clone_an_option_into_selectedcontent;
use crate::html::speculative_html_parser::SpeculativeHtmlParser;
use crate::html::style_element;
use crate::html::template::set_template_contents;
use crate::html::template::template_contents;
use crate::html::the_end;
use crate::incremental_document_parser::IncrementalDocumentParser;
use crate::main_thread_cell::CellHeader;
use crate::main_thread_cell::MainThreadAllocator;
use crate::namespace;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::script_calls;

crate::stage::main_thread_ffi_entries!(without_host);

/// https://html.spec.whatwg.org/multipage/parsing.html#parser-scripting-mode
/// NB: Laid out as C++'s ParserScriptingMode.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(dead_code, reason = "C++ passes them")]
pub enum ParserScriptingMode {
    Normal,
    Disabled,
    Inert,
    Fragment,
}

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    /// Records `source`, the raw word of a live string, as the source of `document`.
    fn web_html_parser_set_document_source(document: &NodeCell, source: usize);
}

script_calls! {
    fn web_dom_document_create_for_fragment_parsing(associated_document: &NodeCell) -> NonNull<NodeCell>;
}

/// What the functions of DOCUMENT_TREE_HOST know of the run of tree construction that calls them.
///
/// Its main thread token is the only one of the run, so that a function that takes the [`HostParser`] by `&` can only
/// read the DOM, and one that takes it by `&mut` holds no read handle from before the call.
struct ParserRun<'a> {
    parser: &'a HtmlParser,
    main_thread: MayRunScript<'a>,
}

impl ParserRun<'_> {
    /// The run, as tree construction passes it to the functions of DOCUMENT_TREE_HOST.
    fn host_parser(&mut self) -> HostParser<'_> {
        // SAFETY: Those functions get the run back with of() and of_mut(). It stays borrowed while the result lives.
        unsafe { HostParser::new(NonNull::from(self).cast()) }
    }

    #[inline(always)]
    fn of<'b>(host: &'b HostParser<'_>) -> &'b ParserRun<'b> {
        // SAFETY: Only host_parser() makes what tree construction passes to the functions of this module, which
        //         borrows the run for as long, and `host` is borrowed for the result.
        unsafe { host.context().cast::<ParserRun<'b>>().as_ref() }
    }

    #[inline(always)]
    fn of_mut<'b>(host: &'b mut HostParser<'_>) -> (&'b HtmlParser, &'b mut MayRunScript<'b>) {
        // SAFETY: As for of(), and `host` is borrowed exclusively for the result. Nothing can store a parser that lives
        //         shorter in the run, as the result has no reference to where the run keeps it.
        let run = unsafe { host.context().cast::<ParserRun<'b>>().as_mut() };
        (run.parser, &mut run.main_thread)
    }
}

/// The node that tree construction holds as `node`.
#[inline(always)]
fn node_of(node: TreeNode) -> NodeRef {
    // SAFETY: Only tree_node() makes the nodes of tree construction, which keeps them alive as a NodeRef has to be.
    unsafe { NodeRef::from_cell_unchecked(node.address().cast()) }
}

/// `node`, as tree construction holds it.
#[inline(always)]
fn tree_node(node: NodeRef) -> TreeNode {
    // SAFETY: The functions of DOCUMENT_TREE_HOST take a node to be the address of its cell. Tree construction holds it
    //         on the stack, or in the state whose nodes the parser visits.
    unsafe { TreeNode::from_address(node.cell_address()) }
}

/// The value of the attribute of the token named `name`, if it has one.
fn token_attribute_value<'a>(attributes: &'a [TreeAttribute<'_>], name: &str) -> Option<Utf16View<'a>> {
    attributes
        .iter()
        .find(|attribute| units_equal_ascii(attribute.local_name.as_fly_string().as_units(), name))
        .map(|attribute| attribute.value)
}

/// The namespace that tree construction gives as `namespace_`, with the code units `namespace_uri` for any other.
fn namespace_from_tree_construction(
    namespace_: RustFfiHtmlNamespace,
    namespace_uri: &[u16],
) -> Option<ak::Utf16FlyString> {
    match namespace_ {
        RustFfiHtmlNamespace::Html => Some(namespace::HTML.clone()),
        RustFfiHtmlNamespace::MathMl => Some(namespace::MATHML.clone()),
        RustFfiHtmlNamespace::Svg => Some(namespace::SVG.clone()),
        RustFfiHtmlNamespace::Other => {
            (!namespace_uri.is_empty()).then(|| ak::Utf16FlyString::from_utf16(namespace_uri))
        }
    }
}

/// The namespace of an attribute of a token that tree construction gives as `namespace_`.
fn attribute_namespace_from_tree_construction(namespace_: RustFfiHtmlAttributeNamespace) -> Option<ak::Utf16FlyString> {
    match namespace_ {
        RustFfiHtmlAttributeNamespace::None => None,
        RustFfiHtmlAttributeNamespace::XLink => Some(namespace::XLINK.clone()),
        RustFfiHtmlAttributeNamespace::Xml => Some(namespace::XML.clone()),
        RustFfiHtmlAttributeNamespace::Xmlns => Some(namespace::XMLNS.clone()),
        // NB: Only the attributes of a fragment context element have other namespaces.
        RustFfiHtmlAttributeNamespace::Other => unreachable!("a token's attribute has a known namespace"),
    }
}

fn fly_string_from_view(view: Utf16View<'_>) -> ak::Utf16FlyString {
    ak::Utf16FlyString::from_utf16_string(&view.into())
}

fn raw_of(string: Option<&ak::Utf16FlyString>) -> usize {
    string.map_or(0, ak::Utf16FlyString::raw_identity)
}

/// https://html.spec.whatwg.org/multipage/parsing.html#create-an-element-for-the-token
fn create_an_element_for_the_token(host: &mut HostParser<'_>, token: ElementForToken<'_>) -> TreeNode {
    let (parser, main_thread) = ParserRun::of_mut(host);
    let ElementForToken {
        intended_parent,
        namespace_,
        namespace_uri,
        local_name,
        attributes: token_attributes,
        had_duplicate_attribute,
        form_element,
        parsing_template_contents,
    } = token;
    let intended_parent = node_of(intended_parent);
    let local_name = local_name.as_fly_string();

    // 1. If the active speculative HTML parser is not null, then return the result of creating a speculative mock
    //    element given namespace, token's tag name, and token's attributes.
    // NB: The active speculative HTML parser runs synchronously to completion, so it is null whenever the real parser
    //     invokes this algorithm. It emits speculative fetch candidates directly instead of producing mock elements.

    // 2. Otherwise, if the parser's parser sanitizer configuration is null, optionally create a speculative mock element
    //    given namespace, token's tag name, and token's attributes.
    // NB: We deliberately skip step 2, the active speculative parser already issues these fetches, so doing it again
    //     here would be redundant.

    // 3. Let document be intendedParent's node document.
    let document = intended_parent.document();

    // 4. Let localName be token's tag name.

    // 5. Let sanitizerConfig be the parser's parser sanitizer configuration.
    let sanitizer_config = parser.sanitizer_configuration.get();
    let namespace = namespace_from_tree_construction(namespace_, namespace_uri.unwrap_or_default());

    // 6. Let sanitizerAction be "Keep".
    // 7. If sanitizerConfig is not null, then set sanitizerAction to the result of getting the sanitizer action for an
    //    element name given localName, namespace, and sanitizerConfig.
    let sanitizer_action = sanitizer_config.map_or(SanitizerAction::Keep, |sanitizer_config| {
        sanitizer_action_for_element_name(local_name, namespace.as_ref(), sanitizer_config)
    });

    // 8. Let is be the value of the "is" attribute in token, if such an attribute exists; otherwise null.
    let mut is = token_attribute_value(token_attributes, "is").map(fly_string_from_view);

    // 9. If is is non-null, sanitizerConfig is non-null, and the result of checking if a sanitizer config allows an
    //    attribute given "is", null, is, localName, namespace, and sanitizerConfig is false, then set is to null.
    if let Some(is_value) = &is
        && let Some(sanitizer_config) = sanitizer_config
        && !sanitizer_config_allows_attribute(
            &ak::fly_string!("is"),
            None,
            &ak::Utf16String::from(is_value),
            local_name,
            namespace.as_ref(),
            sanitizer_config,
        )
    {
        is = None;
    }

    // 15. Let keepRegistryNull be true if namespace is the HTML namespace and a customelementregistry attribute exists
    //     in attributes; otherwise false.
    // NB: These steps are numbered as in the current spec, whose steps around them differ from the older ones here.
    //     Its attributes are those of the token that the sanitizer keeps.
    let keep_registry_null = namespace_ == RustFfiHtmlNamespace::Html
        && token_attribute_value(token_attributes, "customelementregistry").is_some_and(|value| {
            sanitizer_config.is_none_or(|sanitizer_config| {
                sanitizer_config_allows_attribute(
                    &ak::fly_string!("customelementregistry"),
                    None,
                    &value.into(),
                    local_name,
                    namespace.as_ref(),
                    sanitizer_config,
                )
            })
        });

    // 10. Let registry be the result of looking up a custom element registry given intendedParent.
    // 16. If keepRegistryNull is true, then set registry to null.
    let registry = match keep_registry_null {
        true => ElementRegistry::Other(None),
        false => ElementRegistry::look_up(document, intended_parent),
    };

    // 11. Let creationRegistry be registry if sanitizerAction is "Keep"; otherwise null.
    // NOTE: Elements that the sanitizer will remove or replace with their children are created with a null custom
    //       element registry, so creating an element finds no custom element definition and no custom element
    //       constructor runs for them. Removed elements keep the null registry, so their descendants, which look up
    //       their registry from them, don't run constructors either. Replaced elements have their registry set to
    //       registry after creation so that their children inherit it. Likewise, an is attribute that the sanitizer
    //       will remove does not create a customized built-in element.
    let creation_registry = match sanitizer_action {
        SanitizerAction::Keep => registry,
        SanitizerAction::Remove | SanitizerAction::ReplaceWithChildren => ElementRegistry::Other(None),
    };

    // 12. Let definition be null if sanitizerAction is not "Keep"; otherwise the result of looking up a custom element
    //     definition given registry, namespace, localName, and is.
    // SAFETY: The strings are live for the call.
    let name = unsafe { qualified_name::ensure(main_thread, local_name.raw_identity(), 0, raw_of(namespace.as_ref())) };
    // OPTIMIZATION: Only an element in the HTML namespace with an is value or a local name that is a valid custom
    //               element name, which contains a hyphen, can have a definition.
    let may_have_definition =
        namespace_ == RustFfiHtmlNamespace::Html && (is.is_some() || units_contain_ascii(local_name.as_units(), b'-'));
    let definition_registry = may_have_definition
        .then(|| creation_registry.registry(document))
        .flatten();
    // SAFETY: The name is held.
    let has_definition =
        look_up_a_custom_element_definition(definition_registry, unsafe { name.as_ref() }, is.as_ref()).is_some();
    // NB: Script that runs at the microtask checkpoint of step 15 may change which registry intendedParent looks up, for
    //     example by adopting it into another document, and then nothing else may keep this registry alive.
    // SAFETY: The registry is a live cell of the heap of the main thread, and the root is dropped before this returns.
    let _registry_root = definition_registry.map(|registry| unsafe { ForeignCellRoot::new(registry.cell()) });

    // 13. Let willExecuteScript be true if definition is non-null and the parser's fragment context element is null;
    //     otherwise false.
    let will_execute_script = has_definition && !parser.parsing_fragment;

    // 14. Let parserDocument be the parser's Document.
    let parser_document = parser.document();

    // 15. If willExecuteScript is true:
    let queue = will_execute_script.then(|| {
        // 1. Increment document's throw-on-dynamic-markup-insertion counter.
        document
            .document_core()
            .increment_throw_on_dynamic_markup_insertion_counter();

        // 2. If parserDocument is not document, then increment parserDocument's throw-on-dynamic-markup-insertion
        //    counter.
        if parser_document != document {
            parser_document
                .document_core()
                .increment_throw_on_dynamic_markup_insertion_counter();
        }

        // 3. If the JavaScript execution context stack is empty, then perform a microtask checkpoint.
        (microtask_hooks(main_thread)
            .perform_a_checkpoint_if_no_script_runs
            .get(main_thread))();

        // 4. Push a new element queue onto document's relevant agent's custom element reactions stack.
        // NB: The relevant agent of every node is the agent of the main thread.
        push_element_queue(main_thread)
    });

    // 16. Let element be the result of creating an element given document, localName, namespace, prefix, is,
    //     willExecuteScript, and creationRegistry.
    // SAFETY: The name is held.
    let element = create_an_element(
        main_thread,
        document,
        unsafe { name.as_ref() },
        is.as_ref(),
        will_execute_script,
        creation_registry,
    );
    release_qualified_name(main_thread, name);

    // AD-HOC: Let style elements know which document they were originally parsed for.
    //         This is used for the render-blocking logic.
    let class_id = element.class_id();
    if style_element::is_style_element_class(class_id) {
        style_element::set_parser_document(main_thread, element, document);
    }

    // AD-HOC: Let link elements know which document they were originally parsed for.
    //         This is used for the script-blocking and render-blocking logic.
    if class_id == NodeClassId::HTMLLinkElement && !parser.parsing_fragment {
        let is_enabled = token_attribute_value(token_attributes, "disabled").is_none();
        link::set_parser_document(element, document, is_enabled);
    }

    if class_id.is_a(NodeClassId::HTMLMediaElement) {
        // https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
        // When a media element is created by an HTML parser or XML parser, the user agent must set the element's
        // blocked-on-parser flag to true.
        (media_data::ops().set_blocked_on_parser)(element.cell());
    }

    // NB: An element that a URL's fragment may indicate notes that it is on the stack of open elements of its
    //     document's parser, until tree construction pops it, see handle_element_popped(). Tree construction tells of
    //     exactly these elements as it pops them.
    if !parser.parsing_fragment
        && (token_attribute_value(token_attributes, "id").is_some()
            || (class_id == NodeClassId::HTMLAnchorElement
                && token_attribute_value(token_attributes, "name").is_some()))
        && let Some(core) = element.element_core()
    {
        core.set_state_flag(ELEMENT_STATE_OPEN_IN_PARSER, true);
    }

    // 17. If sanitizerAction is "Replace with children", then set element's custom element registry to registry.
    if sanitizer_action == SanitizerAction::ReplaceWithChildren {
        set_custom_element_registry(main_thread, element, registry.registry(document));
    }

    // 24. If keepRegistryNull is true, then set element's keep custom element registry null to true.
    if keep_registry_null {
        set_keep_custom_element_registry_null(main_thread, element, true);
    }

    // 18. For each attribute of token's attributes:
    // A custom element constructor can expose the element before its first attribute.
    // Element-specific change steps can also read other attributes, so keep appending
    // them one at a time in those cases.
    let batch = !token_attributes.is_empty() && !has_definition && can_batch_parser_attributes(element);
    let mut attributes = SmallVec::<[ParserAttribute; 4]>::new();
    if !batch {
        reserve_attributes(element, token_attributes.len());
    }
    for attribute in token_attributes {
        let attribute_local_name = attribute.local_name.as_fly_string();
        let value = ak::Utf16String::from(attribute.value);
        let attribute_namespace = attribute_namespace_from_tree_construction(attribute.namespace_);

        // 1. If sanitizerConfig is not null:
        //    1. Let attrLocalName be attribute's local name if attribute is a namespaced attribute; otherwise
        //       attribute's name.
        //    2. Let attrNamespace be attribute's namespace if attribute is a namespaced attribute; otherwise null.
        //    3. If the result of checking if a sanitizer config allows an attribute given attrLocalName,
        //       attrNamespace, attribute's value, localName, namespace, and sanitizerConfig is false, then continue.
        if let Some(sanitizer_config) = sanitizer_config
            && !sanitizer_config_allows_attribute(
                attribute_local_name,
                attribute_namespace.as_ref(),
                &value,
                local_name,
                namespace.as_ref(),
                sanitizer_config,
            )
        {
            continue;
        }

        // 2. Append attribute to element.
        let prefix = attribute.prefix.map(fly_string_from_view);
        if batch {
            // SAFETY: The names are interned and live for the call.
            let name = unsafe {
                qualified_name::ensure(
                    main_thread,
                    attribute_local_name.raw_identity(),
                    raw_of(prefix.as_ref()),
                    raw_of(attribute_namespace.as_ref()),
                )
            };
            attributes.push(ParserAttribute { name, value });
        } else {
            append_an_attribute_with_interned_name(
                main_thread,
                element,
                attribute_local_name,
                prefix.as_ref(),
                attribute_namespace.as_ref(),
                value,
            );
        }
    }

    if !attributes.is_empty() {
        // SAFETY: The element is new, detached and unobserved. Its steps cannot run
        // script here. We hold the names across them.
        unsafe {
            append_initial_attributes(
                main_thread,
                element,
                &attributes,
                &shared_element_data(document).lists,
                None,
            );
        }
        for attribute in attributes {
            release_qualified_name(main_thread, attribute.name);
        }
    }

    // 19. If willExecuteScript is true:
    if let Some(queue) = queue {
        // 1. Let queue be the result of popping from document's relevant agent's custom element reactions stack.
        //    (This will be the same element queue as was pushed above.)
        // 2. Invoke custom element reactions in queue.
        // NB: This can run script.
        pop_element_queue_and_invoke_reactions(main_thread, queue);

        // 3. If parserDocument is not document, then decrement parserDocument's throw-on-dynamic-markup-insertion
        //    counter.
        if parser_document != document {
            parser_document
                .document_core()
                .decrement_throw_on_dynamic_markup_insertion_counter();
        }

        // 4. Decrement document's throw-on-dynamic-markup-insertion counter.
        document
            .document_core()
            .decrement_throw_on_dynamic_markup_insertion_counter();
    }

    // AD-HOC: The parser sets up SVG script elements like HTML script elements, matching other engines.
    if script::is_script_element_class(element.class_id()) {
        if !parser.parsing_fragment && parser.scripting_mode != ParserScriptingMode::Fragment {
            let from_source = !parser.with_tokenizer(|tokenizer| tokenizer.is_reading_inserted_input());
            script::set_parser_document(main_thread, element, parser_document, from_source);
        }
        if parser.scripting_mode != ParserScriptingMode::Fragment {
            script::set_force_async(main_thread, element, false);
        }
        if had_duplicate_attribute {
            script::set_had_duplicate_attribute_during_tokenization(main_thread, element);
        }
        if parser.parsing_fragment && parser.scripting_mode != ParserScriptingMode::Fragment {
            script::set_already_started(main_thread, element, true);
        }
    }

    // FIXME: 20. If element has an xmlns attribute in the XMLNS namespace whose value is not exactly the same as the
    //            element's namespace, that is a parse error. Similarly, if element has an xmlns:xlink attribute in the
    //            XMLNS namespace whose value is not the XLink Namespace, that is a parse error.

    let is_form_associated_element_but_not_custom =
        is_form_associated_element(element) && !is_form_associated_custom_element(element);

    // 21. If element is a resettable element and not a form-associated custom element, then invoke its reset
    //     algorithm. (This initializes the element's value and checkedness based on the element's attributes.)
    if is_form_associated_element_but_not_custom && is_resettable(element) {
        reset_algorithm(main_thread, element);
    }

    // 22. If element is a form-associated element and not a form-associated custom element, the form element pointer
    //     is not null, the parser is not parsing template contents, the parser's fragment context element is null,
    //     element is either not listed or doesn't have a form attribute, the intendedParent is in the same tree as
    //     the element pointed to by the form element pointer, and the parser's insertion target redirection map[the
    //     element pointed to by the form element pointer] does not exist, then associate element with the form
    //     element pointed to by the form element pointer and set element's parser inserted flag.
    // NB: Tree construction passes a null form element if the parser's fragment context element is non-null or the
    //     insertion target redirection map has an entry for the element pointed to by the form element pointer.
    if let Some(form) = form_element.map(node_of)
        && !parsing_template_contents
        && is_form_associated_element_but_not_custom
    {
        let has_form_attribute = element
            .read(main_thread)
            .as_element()
            .is_some_and(|element| has_attribute(element, ak::fly_string_raw!("form")));
        if (!is_listed(element) || !has_form_attribute) && intended_parent.root() == form.root() {
            associate_with_parser_form(main_thread, element, form);
        }
    }

    // 23. Return element.
    tree_node(element)
}

/// Inserts `node`, which the parser has just created or moves, into `parent` before `child`.
/// https://dom.spec.whatwg.org/#concept-node-insert
pub(crate) fn insert_node_for_parser(
    main_thread: &mut MayRunScript<'_>,
    parent: NodeRef,
    node: NodeRef,
    child: Option<NodeRef>,
) {
    // AD-HOC: While the parser moves the children of the furthest block into a new element, script can put that block
    //         into that element, which then can't go into the block.
    if node.first_child().is_some()
        && node
            .read(main_thread)
            .is_host_including_inclusive_ancestor_of(parent.read(main_thread))
    {
        return;
    }
    with_parser_changing_children(main_thread, parent, |main_thread| {
        // OPTIMIZATION: A tree that the style engine does not track has no style to update as the node joins it.
        if !parent.is_tracked_by_style_engine() {
            parser_insert(main_thread, node, parent, child);
            return;
        }
        let nodes = [node];
        if child.is_some() {
            insert(main_thread, node, &nodes, parent, child, false);
            return;
        }
        let validity = pre_insert(main_thread, node, parent, None, &nodes);
        assert!(validity == PreInsertValidity::Valid, "the parser appends a valid child");
    });
}

/// The child of `parent` at `offset`, before which tree construction inserts, or none to append.
fn child_at_offset(parent: NodeRef, offset: usize) -> Option<NodeRef> {
    if offset == APPEND_CHILD_OFFSET {
        return None;
    }
    let mut child = parent.first_child();
    for _ in 0..offset {
        child = Some(child.expect("an insertion location is within the children of its parent"))
            .and_then(NodeRef::next_sibling);
    }
    child
}

/// The child of `parent` before the one at `offset`, after which tree construction inserts.
fn child_before_offset(parent: NodeRef, offset: usize) -> Option<NodeRef> {
    match offset {
        APPEND_CHILD_OFFSET => parent.last_child(),
        0 => None,
        _ => child_at_offset(parent, offset - 1),
    }
}

/// The string of the data of a Text node with the code units of `text`.
fn text_node_data(text: TreeText<'_>) -> ak::Utf16String {
    if let Some(length) = newline_then_spaces_length(text.text()) {
        return newline_then_spaces_string(length);
    }
    match text.text() {
        // SAFETY: The text says that each of its code units is ASCII.
        Utf16View::Latin1(units) if text.is_ascii() => unsafe { ak::Utf16String::from_ascii_unchecked(units) },
        text => text.into(),
    }
}

// https://html.spec.whatwg.org/multipage/parsing.html#insert-a-character
// NB: Steps 3 to 5, given the adjusted insertion location and the characters of the token and those buffered with it.
fn insert_text(host: &mut HostParser<'_>, location: AdjustedInsertionLocation, text: TreeText<'_>) {
    let (_, main_thread) = ParserRun::of_mut(host);
    let (parent, offset) = (node_of(location.parent), location.offset);

    // 3. If the adjusted insertion location is in a Document node, then return.
    // NOTE: The DOM will not let Document nodes have Text node children, so they are dropped on the floor.
    if parent.node_type() == NodeType::DOCUMENT_NODE {
        return;
    }

    let data = text_node_data(text);

    // 4. If there is a Text node immediately before the adjusted insertion location, then append data to that Text
    //    node's data.
    if let Some(previous_text) =
        child_before_offset(parent, offset).filter(|child| child.class_id().is_a(NodeClassId::Text))
    {
        with_parser_changing_children(main_thread, parent, |main_thread| {
            let length = previous_text.read(main_thread).data().units().len();
            replace_data(main_thread, previous_text, length, 0, data.as_units(), None);
        });
        return;
    }

    // 5. Otherwise, create a new Text node whose data is data and whose node document is the same as that of the
    //    element in which the adjusted insertion location finds itself, and insert the newly created node at the
    //    adjusted insertion location.
    let text = create_text(main_thread, parent, data);
    let child = child_at_offset(parent, offset);
    insert_node_for_parser(main_thread, parent, text, child);
}

fn create_document_type(
    host: &mut HostParser<'_>,
    name: Utf16View<'_>,
    public_id: Utf16View<'_>,
    system_id: Utf16View<'_>,
) -> TreeNode {
    let (parser, main_thread) = ParserRun::of_mut(host);
    tree_node(node_objects::create_document_type(
        main_thread,
        parser.document(),
        fly_string_from_view(name),
        public_id.into(),
        system_id.into(),
    ))
}

fn create_comment(host: &mut HostParser<'_>, data: Utf16View<'_>) -> TreeNode {
    let (parser, main_thread) = ParserRun::of_mut(host);
    tree_node(node_objects::create_comment(
        main_thread,
        parser.document(),
        data.into(),
    ))
}

fn create_processing_instruction(host: &mut HostParser<'_>, target: Utf16View<'_>, data: Utf16View<'_>) -> TreeNode {
    let (parser, main_thread) = ParserRun::of_mut(host);
    tree_node(node_objects::create_processing_instruction(
        main_thread,
        parser.document(),
        data.into(),
        fly_string_from_view(target),
    ))
}

fn append_child(host: &mut HostParser<'_>, parent: TreeNode, child: TreeNode) {
    let (_, main_thread) = ParserRun::of_mut(host);
    insert_node_for_parser(main_thread, node_of(parent), node_of(child), None);
}

// https://html.spec.whatwg.org/multipage/parsing.html#insert-an-element-at-the-adjusted-insertion-location
// NB: Steps 5 to 7, which push and pop an element queue where `queue_custom_element_reactions` says the parser's
//     fragment context element is null, and step 6, which inserts the node at the adjusted insertion location.
fn insert_node(
    host: &mut HostParser<'_>,
    location: AdjustedInsertionLocation,
    child: TreeNode,
    queue_custom_element_reactions: bool,
) {
    let (_, main_thread) = ParserRun::of_mut(host);
    let (parent, child) = (node_of(location.parent), node_of(child));
    // NB: The relevant agent of every node is the agent of the main thread.
    let queue = (queue_custom_element_reactions && child.is_element()).then(|| push_element_queue(main_thread));
    let reference_child = child_at_offset(parent, location.offset);
    insert_node_for_parser(main_thread, parent, child, reference_child);
    if let Some(queue) = queue {
        // NB: This can run script, which tree construction is ready for.
        pop_element_queue_and_invoke_reactions(main_thread, queue);
    }
}

// https://html.spec.whatwg.org/multipage/parsing.html#adoptionAgency
// NB: Steps 20 and 21 of the outer loop, given the (target, refNode) pair computed by step 18, in the unsanitized case,
//     in which lastNode is non-null.
fn reinsert_last_node(host: &mut HostParser<'_>, location: AdjustedInsertionLocation, last_node: TreeNode) {
    let (_, main_thread) = ParserRun::of_mut(host);
    let (target, last_node) = (node_of(location.parent), node_of(last_node));
    let ref_node = child_at_offset(target, location.offset);

    // 20. If lastNode is non-null and lastNode's parent is non-null, then remove lastNode.
    if last_node.parent().is_some() {
        remove(main_thread, last_node, false);
    }

    // 21. If all of the following are true:
    //     - lastNode is non-null;
    //     - lastNode's parent is null;
    //     - lastNode is not a host-including inclusive ancestor of target;
    //     - target is not a Document node, or it does not have an element child; and
    //     - refNode is null or its parent is target,
    let can_insert = {
        let (target_node, last_node_node) = (target.read(main_thread), last_node.read(main_thread));
        last_node.parent().is_none()
            && !last_node_node.is_host_including_inclusive_ancestor_of(target_node)
            && (target.node_type() != NodeType::DOCUMENT_NODE || !target_node.children().any(Node::is_element))
            && ref_node.is_none_or(|ref_node| ref_node.parent() == Some(target))
    };
    if can_insert {
        // then:
        // 1. Assert: ensure pre-insert validity given lastNode, target, refNode, and « » does not throw.
        assert!(
            ensure_pre_insert_validity_of(main_thread, last_node, target, ref_node, ChildrenToExclude::Nothing)
                == PreInsertValidity::Valid
        );

        // 2. Insert lastNode into target before refNode.
        insert_node_for_parser(main_thread, target, last_node, ref_node);
    }
}

// NB: Appends each child of `from` to `to`, as tree construction does for the children of the furthest block in the
//     adoption agency algorithm.
fn move_all_children(host: &mut HostParser<'_>, from: TreeNode, to: TreeNode) {
    let (_, main_thread) = ParserRun::of_mut(host);
    let (from, to) = (node_of(from), node_of(to));
    with_rooted_nodes(main_thread, |main_thread, children| {
        push_children(from, children);
        for &child in children.as_slice() {
            // AD-HOC: Removing a child can run script that changes the tree. A child stays out of `to` where that
            //         script moved it, or where it can't go there any longer.
            if child.parent() != Some(from) {
                continue;
            }
            remove(main_thread, child, false);
            if child.parent().is_none() {
                pre_insert(main_thread, child, to, None, &[child]);
            }
        }
    });
}

fn remove_node(host: &mut HostParser<'_>, node: TreeNode) {
    remove(ParserRun::of_mut(host).1, node_of(node), true);
}

fn parent_node(_: &HostParser<'_>, node: TreeNode) -> Option<TreeNode> {
    node_of(node).parent().map(tree_node)
}

fn child_at_index(_: &HostParser<'_>, parent: TreeNode, index: usize) -> Option<TreeNode> {
    node_of(parent).children().nth(index).map(tree_node)
}

fn node_index(host: &HostParser<'_>, node: TreeNode) -> usize {
    node_of(node).read(&ParserRun::of(host).main_thread).index()
}

fn is_shadow_host(_: &HostParser<'_>, node: TreeNode) -> bool {
    node_of(node).shadow_root().is_some()
}

// https://html.spec.whatwg.org/multipage/parsing.html#insert-an-element-at-the-adjusted-insertion-location
// NB: The conditions of step 2.
fn element_cannot_be_inserted(host: &HostParser<'_>, target_parent: TreeNode, element: TreeNode) -> bool {
    let main_thread = &ParserRun::of(host).main_thread;
    let target_parent = node_of(target_parent).read(main_thread);
    let element = node_of(element).read(main_thread);

    // - element's parent is non-null;
    element.parent().is_some()
        // - element is a host-including inclusive ancestor of targetParent; or
        || element.is_host_including_inclusive_ancestor_of(target_parent)
        // - targetParent is a Document node that already has an element child,
        || (target_parent.node_type() == NodeType::DOCUMENT_NODE && target_parent.children().any(Node::is_element))
}

fn template_content(_: &mut HostParser<'_>, element: TreeNode) -> TreeNode {
    tree_node(template_contents(node_of(element)))
}

fn set_template_content(_: &mut HostParser<'_>, element: TreeNode, content: TreeNode) {
    let content = node_of(content);
    assert!(
        content.document_fragment_core().is_some(),
        "template contents are a DocumentFragment"
    );
    set_template_contents(node_of(element), content);
}

fn attach_declarative_shadow_root(host: &mut HostParser<'_>, init: DeclarativeShadowRootInit) -> Option<TreeNode> {
    let (_, main_thread) = ParserRun::of_mut(host);
    let element = node_of(init.host);
    if element.shadow_root().is_some() {
        return None;
    }
    let options = AttachShadowRootOptions {
        closed: init.mode == RustFfiHtmlShadowRootMode::Closed,
        delegates_focus: init.delegates_focus,
        serializable: init.serializable,
        slot_assignment: match init.slot_assignment {
            RustFfiHtmlSlotAssignmentMode::Manual => SLOT_ASSIGNMENT_MANUAL,
            RustFfiHtmlSlotAssignmentMode::Named => SLOT_ASSIGNMENT_NAMED,
        },
        clonable: init.clonable,
        registry: match init.keep_custom_element_registry_null {
            true => None,
            false => CustomElementRegistry::of_document(element.document()),
        },
    };
    attach_a_shadow_root(main_thread, element, &options).ok()?;

    let shadow_root = element.shadow_root().expect("a shadow root was attached");
    let mut flags = SHADOW_ROOT_DECLARATIVE | SHADOW_ROOT_AVAILABLE_TO_ELEMENT_INTERNALS;
    if init.keep_custom_element_registry_null {
        flags |= SHADOW_ROOT_KEEP_CUSTOM_ELEMENT_REGISTRY_NULL;
    }
    core_of(&shadow_root).add_flags(flags);
    Some(tree_node(shadow_root))
}

// NB: The shadowroot* attribute states of a template element, as the bit flags that tree construction takes.
fn declarative_shadow_root_attributes(host: &HostParser<'_>, element: TreeNode) -> u32 {
    let template = node_of(element)
        .read(&ParserRun::of(host).main_thread)
        .as_element()
        .expect("a template is an element");
    let mut result = 0;
    if let Some(mode) = attribute(template, ak::fly_string_raw!("shadowrootmode")) {
        if mode.units().eq_ignore_ascii_case("open") {
            result |= 1;
        } else if mode.units().eq_ignore_ascii_case("closed") {
            result |= 2;
        }
    }
    if has_attribute(template, ak::fly_string_raw!("shadowrootdelegatesfocus")) {
        result |= 1 << 2;
    }
    if has_attribute(template, ak::fly_string_raw!("shadowrootserializable")) {
        result |= 1 << 3;
    }
    if attribute(template, ak::fly_string_raw!("shadowrootslotassignment"))
        .is_some_and(|slot_assignment| slot_assignment.units().eq_ignore_ascii_case("manual"))
    {
        result |= 1 << 4;
    }
    if has_attribute(template, ak::fly_string_raw!("shadowrootclonable")) {
        result |= 1 << 5;
    }
    if has_attribute(template, ak::fly_string_raw!("shadowrootcustomelementregistry")) {
        result |= 1 << 6;
    }
    result
}

fn document_node(host: &HostParser<'_>) -> TreeNode {
    tree_node(ParserRun::of(host).parser.document())
}

/// The document element of the parser's Document, if it is an html element.
fn document_html_element(host: &HostParser<'_>) -> Option<TreeNode> {
    the_html_element(ParserRun::of(host).parser.document()).map(tree_node)
}

fn set_document_quirks_mode(host: &mut HostParser<'_>, mode: QuirksMode) {
    let (parser, main_thread) = ParserRun::of_mut(host);
    let document = parser.document();
    if !document
        .document_core()
        .has_lifecycle_flag(DocumentLifecycleFlag::ParserCannotChangeTheMode)
    {
        set_document_mode(main_thread, document, mode);
    }
    // OPTIMIZATION: A document records its user-agent and user sheets once it knows its mode, which decides which
    //               user-agent sheets it takes and how their selectors compile, rather than in its first style update.
    //               The render owner takes their rules in beside the parser, compiling the selectors of the user agent
    //               rules the process has not compiled yet, so the first style update does not wait on it.
    // NB: A document nothing renders, as DOMParser makes, never styles anything.
    if node_navigable(document).is_some() {
        record_non_author_sheets(main_thread, document);
        host_of(document).stream_writes_now();
    }
}

fn document_is_iframe_srcdoc_document(host: &HostParser<'_>) -> bool {
    // NB: Only an iframe's srcdoc resource is loaded from about:srcdoc, so a document with that URL is the iframe
    //     srcdoc document made from it.
    // FIXME: The document stays an iframe srcdoc document for good, but document.open() gives it the URL of the
    //        document that opened it, after which it is no longer recognized here.
    url_matches_about_srcdoc(&ParserRun::of(host).parser.document().document_core().url.get())
}

// https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-inbody
// NB: The steps for each attribute of an "html" or "body" start tag token in the "in body" insertion mode.
fn add_missing_attribute(host: &mut HostParser<'_>, element: TreeNode, local_name: &HtmlName, value: Utf16View<'_>) {
    let (parser, main_thread) = ParserRun::of_mut(host);
    let (element, local_name, value) = (node_of(element), local_name.as_fly_string(), value.into());
    // NB: The style attribute is written out first where script changed its declarations, as reading it does.
    synchronize_attribute(main_thread, element, || {
        local_name.raw_identity() == ak::fly_string_raw!("style")
    });
    let (element_local_name, element_namespace, has_attribute_already) = {
        let element = element.read(main_thread).as_element().expect("an html or body element");
        (
            element.local_name().to_fly_string(),
            element.namespace().map(FlyStringField::to_fly_string),
            // NB: Names are interned, so equal names are the same string.
            element
                .attributes()
                .iter()
                .any(|attribute| attribute.name().as_string().raw_identity() == local_name.raw_identity()),
        )
    };

    // 1. If the parser's parser sanitizer configuration is not null and the result of checking if a sanitizer config
    //    allows an attribute given attribute's name, null, attribute's value, element's local name, element's
    //    namespace, and the parser's parser sanitizer configuration is false, then continue.
    if let Some(sanitizer_config) = parser.sanitizer_configuration.get()
        && !sanitizer_config_allows_attribute(
            local_name,
            None,
            &value,
            &element_local_name,
            element_namespace.as_ref(),
            sanitizer_config,
        )
    {
        return;
    }

    // 2. If element does not have an attribute whose name is attribute's name, then add attribute's name and its
    //    corresponding value to element.
    if !has_attribute_already {
        append_an_attribute_with_interned_name(main_thread, element, local_name, None, None, value);
    }
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#get-the-sanitizer-action-for-an-element-name
// NB: Gives the sanitizer action for element's local name and namespace, given the parser's parser sanitizer
//     configuration, which must not be null.
fn sanitizer_action(host: &HostParser<'_>, element: TreeNode) -> TreeSanitizerAction {
    let ParserRun { parser, main_thread } = ParserRun::of(host);
    let element = node_of(element);
    let (local_name, namespace) = {
        let element = element.read(main_thread).as_element().expect("an element");
        (
            element.local_name().to_fly_string(),
            element.namespace().map(FlyStringField::to_fly_string),
        )
    };
    let sanitizer_config = parser
        .sanitizer_configuration
        .get()
        .expect("a parser sanitizer configuration");
    match sanitizer_action_for_element_name(&local_name, namespace.as_ref(), sanitizer_config) {
        SanitizerAction::Keep => TreeSanitizerAction::Keep,
        SanitizerAction::Remove => TreeSanitizerAction::Remove,
        SanitizerAction::ReplaceWithChildren => TreeSanitizerAction::ReplaceWithChildren,
    }
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#sanitizer-config-allows-processing-instruction-target
// NB: This is for the parser's parser sanitizer configuration, which must not be null.
fn sanitizer_allows_processing_instruction_target(host: &HostParser<'_>, target: Utf16View<'_>) -> bool {
    let sanitizer_config = ParserRun::of(host)
        .parser
        .sanitizer_configuration
        .get()
        .expect("a parser sanitizer configuration");
    sanitizer_config_allows_processing_instruction_target(&target.into(), sanitizer_config)
}

fn set_script_source_line(host: &mut HostParser<'_>, element: TreeNode, source_line_number: usize) {
    let element = node_of(element);
    if script::is_script_element_class(element.class_id()) {
        script::set_source_line_number(ParserRun::of_mut(host).1, element, source_line_number);
    }
}

fn mark_script_already_started(host: &mut HostParser<'_>, element: TreeNode) {
    let element = node_of(element);
    if element.class_id() == NodeClassId::HTMLScriptElement {
        script::set_already_started(ParserRun::of_mut(host).1, element, true);
    }
}

fn handle_element_popped(host: &mut HostParser<'_>, element: TreeNode) {
    let (_, main_thread) = ParserRun::of_mut(host);
    let node = node_of(element);
    // https://html.spec.whatwg.org/multipage/semantics.html#update-a-style-block
    // When a style element is popped off the stack of open elements of an HTML parser or XML parser,
    // the user agent must run the update a style block algorithm.
    if style_element::is_style_element_class(node.class_id()) {
        style_element::did_pop_off_parser_stack_of_open_elements(main_thread, node);
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#finish-parsing-the-children
    // To finish parsing the children of an element element:
    // 1. Process internal resource links given element's node document.
    // NB: Only popping an element that a URL's fragment may indicate can change what the links do.
    if let Some(core) = node.element_core()
        && core.has_state_flag(ELEMENT_STATE_OPEN_IN_PARSER)
    {
        core.set_state_flag(ELEMENT_STATE_OPEN_IN_PARSER, false);
        crate::html::link::process_internal_resource_links_for_element(main_thread, node.document(), node);
    }

    // https://html.spec.whatwg.org/multipage/form-elements.html#the-option-element
    // When an option element is popped off the stack of open elements of an HTML parser or XML parser,
    // the user agent must run maybe clone an option into selectedcontent given the option element.
    // AD-HOC: The tree builder flushes buffered text before it calls this, so the option's content is up-to-date before
    //         cloning.
    if node.class_id() == NodeClassId::HTMLOptionElement {
        maybe_clone_an_option_into_selectedcontent(main_thread, node);
    }

    // https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
    // When a media element is popped off the stack of open elements of an HTML parser or XML parser, the user agent
    // must honor user preferences for automatic text track selection, populate the list of pending text tracks, and set
    // the element's blocked-on-parser flag to false.
    if node.class_id().is_a(NodeClassId::HTMLMediaElement) {
        (media_data::ops().popped_off_parser_stack.get(main_thread))(node.cell());
    }
}

fn set_script_text_from_parser(host: &mut HostParser<'_>, element: TreeNode) {
    script::set_script_text_from_parser(ParserRun::of_mut(host).1, node_of(element));
}

/// The DOM operations of tree construction.
static DOCUMENT_TREE_HOST: TreeHost = TreeHost {
    document_node,
    document_html_element,
    set_document_quirks_mode,
    document_is_iframe_srcdoc_document,
    create_document_type,
    create_comment,
    create_processing_instruction,
    insert_text,
    add_missing_attribute,
    remove_node,
    handle_element_popped,
    set_script_source_line,
    mark_script_already_started,
    parent_node,
    element_cannot_be_inserted,
    node_index,
    create_element: create_an_element_for_the_token,
    append_child,
    insert_node,
    reinsert_last_node,
    move_all_children,
    template_content,
    attach_declarative_shadow_root,
    set_template_content,
    is_shadow_host,
    sanitizer_action,
    sanitizer_allows_processing_instruction_target,
    child_at_index,
    declarative_shadow_root_attributes,
    set_script_text_from_parser,
};

static PARSER_TYPE_INFO: CellTypeInfo = type_info_of::<HtmlParser>(None);

// SAFETY: The type info is that of parsers.
static PARSER_ALLOCATOR: MainThreadAllocator<HtmlParser> = unsafe { MainThreadAllocator::new(&PARSER_TYPE_INFO) };

/// What a parser parses.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HtmlParserKind {
    /// A parser of the document whose input stream holds the input.
    WithInput,
    /// A parser of the document whose input stream is open, and empty.
    WithOpenInputStream,
    /// As WithOpenInputStream, for a script-created parser.
    ScriptCreated,
    /// A parser for the HTML fragment parsing algorithm whose input stream holds the input, which is not the document's
    /// parser.
    Fragment,
}

/// An HTML parser, https://html.spec.whatwg.org/multipage/parsing.html#html-parser
/// NB: C++ sees it as an HTML::HTMLParser.
#[repr(C)]
pub struct HtmlParser {
    cell_header: CellHeader,

    /// The parser's Document.
    document: NodeRef,
    /// The input the parser was created with, for the document's source.
    source: ak::Utf16String,

    /// NB: Only borrowed for as long as no call into C++ is made, see the module documentation.
    tokenizer: UnsafeCell<RustFfiTokenizerHandle>,
    /// NB: Tree construction runs with a pointer to this, see TreeConstruction::run().
    tree_construction: UnsafeCell<TreeConstruction>,

    /// https://html.spec.whatwg.org/multipage/parsing.html#scripting-mode
    scripting_mode: ParserScriptingMode,
    /// Whether the parser runs the HTML fragment parsing algorithm.
    parsing_fragment: bool,
    /// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#script-created-parser
    script_created: bool,
    /// https://html.spec.whatwg.org/multipage/parsing.html#allow-declarative-shadow-roots
    allow_declarative_shadow_roots: Cell<bool>,
    /// https://html.spec.whatwg.org/multipage/parsing.html#parser-sanitizer-configuration
    sanitizer_configuration: OnceCell<Box<SanitizerConfiguration>>,
    /// https://html.spec.whatwg.org/multipage/parsing.html#active-speculative-html-parser
    /// NB: Whether the speculative HTML parser below is the active one.
    has_active_speculative_html_parser: Cell<bool>,
    /// The speculative HTML parser that the active one is whenever it's not null, so that it can go on from where it
    /// stopped while this parser hasn't got past there.
    speculative_html_parser: Cell<Option<Box<SpeculativeHtmlParser>>>,

    /// https://html.spec.whatwg.org/multipage/parsing.html#abort-a-parser
    aborted: Cell<bool>,
    /// https://html.spec.whatwg.org/multipage/parsing.html#parser-pause-flag
    parser_pause_flag: Cell<bool>,
    /// https://html.spec.whatwg.org/multipage/parsing.html#stop-parsing
    stop_parsing: Cell<bool>,
    /// Whether a resume check is deferred, see schedule_resume_check().
    resume_check_pending: Cell<bool>,
    /// Whether the owner of the parser has appended all of the response body to its input stream.
    streaming_body_is_exhausted: Cell<bool>,
    /// https://html.spec.whatwg.org/multipage/parsing.html#script-nesting-level
    script_nesting_level: Cell<usize>,
    /// https://html.spec.whatwg.org/multipage/parsing.html#concept-encoding-confidence
    encoding_confidence: Cell<EncodingConfidence>,
    has_inserted_input: Cell<bool>,
    /// Whether "the end" runs for the parser once it stops parsing.
    run_the_end_when_parsing_stops: Cell<bool>,
    /// The incremental document parser that feeds the parser the response body of its document, if one does.
    owner: Cell<Option<NonNull<IncrementalDocumentParser>>>,
    /// Whether the owner has heard that the parser has finished with its input.
    notified_owner_of_parsing_complete: Cell<bool>,
}

/// A field that holds a parser or null, laid out as C++'s GC::Member<HTML::HTMLParser>, which is what C++ sees it as.
#[derive(Trace)]
#[repr(transparent)]
pub struct HtmlParserMember(WrappableMember);

impl HtmlParserMember {
    #[inline(always)]
    pub(crate) const fn null() -> Self {
        Self(WrappableMember::null())
    }

    #[inline(always)]
    pub(crate) fn get(&self) -> Option<NonNull<HtmlParser>> {
        self.0.get().map(NonNull::cast)
    }

    #[inline(always)]
    pub(crate) fn set(&self, parser: Option<NonNull<HtmlParser>>) {
        match parser {
            Some(parser) => self.0.set(parser.cast()),
            None => self.0.clear(),
        }
    }
}

// SAFETY: Visits every cell that the parser keeps alive.
unsafe impl Trace for HtmlParser {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        visitor.visit_slot(&self.document);

        // NB: The collector runs no script, so nothing borrows the state meanwhile.
        self.with_tree_construction(|tree_construction| {
            tree_construction.visit_nodes(|node| visitor.visit(node_of(node)));
        });

        if let Some(owner) = self.owner.get() {
            // SAFETY: The owner is a live cell, which this keeps alive.
            unsafe { visitor.visit_foreign_cell(owner.cast()) };
        }
    }
}

// SAFETY: The parser is #[repr(C)], and starts with the header of its cell.
unsafe impl RustCell for HtmlParser {
    const NAME: &'static str = "HTMLParser";
}

/// The code units of `view`, which C++ lends for the duration of the call it is passed to.
///
/// # Safety
///
/// The view must name as many live code units as its length says.
pub(crate) unsafe fn utf16_view_from_ffi<'a>(view: RustFfiHtmlUtf16View) -> Utf16View<'a> {
    if view.length == 0 {
        Utf16View::Latin1(&[])
    } else if !view.latin1.is_null() {
        // SAFETY: Guaranteed by the caller.
        Utf16View::Latin1(unsafe { ak::slice_from_raw_parts(view.latin1, view.length) })
    } else {
        // SAFETY: Guaranteed by the caller.
        Utf16View::Utf16(unsafe { ak::slice_from_raw_parts(view.utf16, view.length) })
    }
}

fn code_units(units: Utf16StringUnits<'_>) -> impl Iterator<Item = u16> + '_ {
    (0..units.len()).map(move |index| units.code_unit_at(index))
}

/// The bytes of an encoding label held in `units`, of which only ASCII code units can be part of a label.
fn label_bytes(units: Utf16StringUnits<'_>) -> Vec<u8> {
    code_units(units)
        .map(|code_unit| u8::try_from(code_unit).ok().filter(u8::is_ascii).unwrap_or(0))
        .collect()
}

impl HtmlParser {
    pub(crate) fn streaming_body_is_exhausted(&self) -> bool {
        self.streaming_body_is_exhausted.get()
    }

    /// A new parser of `document`, as `kind` says, whose input stream holds `input_stream`, and whose document has
    /// `source` as its source. Associates it with the document, unless it parses a fragment.
    fn create(
        main_thread: &mut MainThread<'_>,
        document: NodeRef,
        kind: HtmlParserKind,
        scripting_mode: ParserScriptingMode,
        input_stream: CodeUnits,
        source: ak::Utf16String,
        encoding_confidence: EncodingConfidence,
    ) -> NonNull<HtmlParser> {
        let mut tokenizer = HtmlTokenizer::new(input_stream);
        if matches!(
            kind,
            HtmlParserKind::WithOpenInputStream | HtmlParserKind::ScriptCreated
        ) {
            tokenizer.set_input_stream_closed(false);
        }
        let parser = HtmlParser {
            cell_header: CellHeader::new(),
            document,
            source,
            tokenizer: UnsafeCell::new(RustFfiTokenizerHandle { tokenizer }),
            tree_construction: UnsafeCell::new(TreeConstruction::default()),
            scripting_mode,
            parsing_fragment: kind == HtmlParserKind::Fragment,
            script_created: kind == HtmlParserKind::ScriptCreated,
            allow_declarative_shadow_roots: Cell::new(false),
            sanitizer_configuration: OnceCell::new(),
            has_active_speculative_html_parser: Cell::new(false),
            speculative_html_parser: Cell::new(None),
            aborted: Cell::new(false),
            parser_pause_flag: Cell::new(false),
            stop_parsing: Cell::new(false),
            resume_check_pending: Cell::new(false),
            streaming_body_is_exhausted: Cell::new(false),
            script_nesting_level: Cell::new(0),
            encoding_confidence: Cell::new(encoding_confidence),
            has_inserted_input: Cell::new(false),
            run_the_end_when_parsing_stops: Cell::new(false),
            owner: Cell::new(None),
            notified_owner_of_parsing_complete: Cell::new(false),
        };
        let parser = PARSER_ALLOCATOR.allocate(main_thread, document, parser);
        if kind != HtmlParserKind::Fragment {
            document.document_core().associate_parser(parser);
        }
        parser
    }

    fn tokenizer(&self) -> *mut HtmlTokenizer {
        // SAFETY: The handle lives as long as the parser.
        unsafe { &raw mut (*self.tokenizer.get()).tokenizer }
    }

    /// Runs `callback` with the tokenizer, which must not call into C++.
    fn with_tokenizer<R>(&self, callback: impl FnOnce(&mut HtmlTokenizer) -> R) -> R {
        // SAFETY: No other reference to the tokenizer is live, as nothing that borrows it calls into C++, which is
        //         the only way back into this parser.
        callback(unsafe { &mut *self.tokenizer() })
    }

    fn tree_construction(&self) -> *mut TreeConstruction {
        self.tree_construction.get()
    }

    /// The tree construction stage of the parser, which runs `callback` without calling into C++.
    fn with_tree_construction<R>(&self, callback: impl FnOnce(&mut TreeConstruction) -> R) -> R {
        // SAFETY: As for with_tokenizer(). Tree construction holds no reference to its state between its runs.
        callback(unsafe { &mut *self.tree_construction() })
    }

    /// The parser's Document.
    pub(crate) fn document(&self) -> NodeRef {
        self.document
    }

    pub(crate) fn switch_the_tokenizer_to_the_plaintext_state(&self) {
        self.with_tokenizer(|tokenizer| tokenizer.switch_to(State::PLAINTEXT));
    }

    pub(crate) fn set_allow_declarative_shadow_roots(&self, allow: bool) {
        self.allow_declarative_shadow_roots.set(allow);
    }

    /// NB: For a fragment parser, this must come after begin_fragment(), which resets tree construction.
    fn set_sanitizer_configuration(&self, configuration: Box<SanitizerConfiguration>) {
        let allows_comments = sanitizer_config_allows_comments(&configuration);
        assert!(
            self.sanitizer_configuration.set(configuration).is_ok(),
            "the parser has no parser sanitizer configuration"
        );
        self.with_tree_construction(|tree_construction| tree_construction.set_sanitizer(true, allows_comments));
    }

    /// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#script-created-parser
    pub(crate) fn is_script_created(&self) -> bool {
        self.script_created
    }

    /// https://html.spec.whatwg.org/multipage/parsing.html#script-nesting-level
    pub(crate) fn script_nesting_level(&self) -> usize {
        self.script_nesting_level.get()
    }

    /// https://html.spec.whatwg.org/multipage/parsing.html#insertion-point
    pub(crate) fn is_insertion_point_defined(&self) -> bool {
        self.with_tokenizer(|tokenizer| tokenizer.is_insertion_point_defined())
    }

    /// Lets the insertion point of the parser be just before the next input character.
    pub(crate) fn update_insertion_point(&self) {
        self.with_tokenizer(HtmlTokenizer::update_insertion_point);
    }

    /// Inserts `input` into the input stream of the parser just before the insertion point.
    pub(crate) fn insert_input_at_insertion_point(&self, input: Utf16View<'_>) {
        // INTEROP: document.write() can insert all or part of a meta tag. Browsers keep the encoding
        //          selected from the response bytes even when the inserted markup declares another one.
        if !input.is_empty() {
            self.has_inserted_input.set(true);
        }
        self.with_tokenizer(|tokenizer| tokenizer.insert_input_at_insertion_point(input));
    }

    /// Inserts an explicit "EOF" character at the end of the input stream of the parser.
    pub(crate) fn insert_eof(&self) {
        self.with_tokenizer(HtmlTokenizer::insert_eof);
    }

    /// Has "the end" run for the parser once it stops parsing, which is once it reaches the explicit "EOF" character if
    /// the parser is script-created.
    pub(crate) fn run_the_end_when_parsing_stops(&self) {
        self.run_the_end_when_parsing_stops.set(true);
    }

    /// Whether the parser runs the HTML fragment parsing algorithm.
    pub(crate) fn is_parsing_fragment(&self) -> bool {
        self.parsing_fragment
    }

    /// https://html.spec.whatwg.org/multipage/parsing.html#active-speculative-html-parser
    pub(crate) fn has_active_speculative_html_parser(&self) -> bool {
        self.has_active_speculative_html_parser.get()
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#start-the-speculative-html-parser
    fn start_the_speculative_html_parser(&self, main_thread: &mut MayRunScript<'_>) {
        // 1. Optionally, return.
        // NOTE: We do not opt out.

        // 2. If parser's active speculative HTML parser is not null, then stop the speculative HTML parser for parser.
        if self.has_active_speculative_html_parser.get() {
            self.stop_the_speculative_html_parser();
        }

        // 3. Let speculativeParser be a new speculative HTML parser, with the same state as parser.
        // OPTIMIZATION: The spec says user agents can restart speculative parsing more efficiently, as long as the end
        //               result is equivalent. So, while this parser hasn't got past where the last speculative parser
        //               stopped, the new one goes on from there rather than scanning the input up to there again. That
        //               keeps a document with many parser-blocking scripts from being scanned once for each of them.
        let mut speculative_parser = self.speculative_html_parser.take().unwrap_or_else(|| {
            Box::new(SpeculativeHtmlParser::new(
                self.scripting_mode != ParserScriptingMode::Disabled,
            ))
        });
        let document_base_url = self.document.document_object().base_url();
        self.with_tokenizer(|tokenizer| speculative_parser.take_unscanned_input(tokenizer, document_base_url));

        // 4. Let speculativeDoc be a new isomorphic representation of parser's Document, where all elements are instead
        //    speculative mock elements. Let speculativeParser parse into speculativeDoc.
        // NOTE: The preload scanner emits speculative fetch candidates directly, so we do not materialize a
        //       speculativeDoc tree or speculative mock elements.

        // 5. Set parser's active speculative HTML parser to speculativeParser.
        self.has_active_speculative_html_parser.set(true);

        // 6. In parallel, run speculativeParser until it is stopped or until it reaches the end of its input stream.
        speculative_parser.run(main_thread, self.document(), || {
            self.has_active_speculative_html_parser.get()
        });
        self.speculative_html_parser.set(Some(speculative_parser));
    }

    /// Has the speculative HTML parser go on with input that arrived after it reached the end of what there was, while a
    /// script still blocks this parser.
    /// NB: In the spec, the speculative HTML parser runs in parallel for as long as the parser is blocked, so it sees such
    ///     input as it arrives.
    pub(crate) fn continue_the_speculative_html_parser(&self, main_thread: &mut MayRunScript<'_>) {
        // NB: While a script runs, whatever ran it starts the speculative HTML parser if the parser stays blocked.
        if !self.parser_pause_flag.get()
            || !self.has_active_speculative_html_parser.get()
            || self.script_nesting_level.get() != 0
            || self.aborted.get()
            || self.stop_parsing.get()
        {
            return;
        }
        self.start_the_speculative_html_parser(main_thread);
    }

    /// https://html.spec.whatwg.org/multipage/parsing.html#stop-the-speculative-html-parser
    pub(crate) fn stop_the_speculative_html_parser(&self) {
        // 1. Let speculativeParser be parser's active speculative HTML parser.
        // 2. If speculativeParser is null, then return.
        // 3. Throw away any pending content in speculativeParser's input stream, and discard any future content that
        //    would have been added to it.
        // NB: Starting the speculative HTML parser again hands it the input it has not scanned anew.
        // 4. Set parser's active speculative HTML parser to null.
        self.has_active_speculative_html_parser.set(false);
    }

    /// Sets the insertion point of the parser to undefined, together with any old insertion point a script end tag
    /// would restore it to.
    pub(crate) fn discard_insertion_points(&self) {
        self.with_tokenizer(HtmlTokenizer::discard_insertion_points);
    }

    /// https://html.spec.whatwg.org/multipage/parsing.html#abort-a-parser
    pub(crate) fn is_aborted(&self) -> bool {
        self.aborted.get()
    }

    /// https://html.spec.whatwg.org/multipage/parsing.html#stop-parsing
    pub(crate) fn is_stopped(&self) -> bool {
        self.stop_parsing.get()
    }

    /// https://html.spec.whatwg.org/multipage/parsing.html#parser-pause-flag
    pub(crate) fn is_paused(&self) -> bool {
        self.parser_pause_flag.get()
    }

    pub(crate) fn can_change_encoding_from_meta(&self) -> bool {
        self.encoding_confidence.get() == EncodingConfidence::Tentative && !self.has_inserted_input.get()
    }

    pub(crate) fn encoding_confidence(&self) -> EncodingConfidence {
        self.encoding_confidence.get()
    }

    pub(crate) fn set_encoding_confidence(&self, confidence: EncodingConfidence) {
        self.encoding_confidence.set(confidence);
    }

    /// Records that the owner of the parser has appended all of the response body to its input stream.
    pub(crate) fn did_exhaust_streaming_body(&self) {
        self.streaming_body_is_exhausted.set(true);
    }

    pub(crate) fn is_input_stream_closed(&self) -> bool {
        self.with_tokenizer(|tokenizer| tokenizer.is_input_stream_closed())
    }

    pub(crate) fn append_to_input_stream(&self, input: Utf16View<'_>) {
        if input.is_empty() {
            return;
        }
        self.with_tokenizer(|tokenizer| tokenizer.append_input(input));
    }

    pub(crate) fn close_input_stream(&self) {
        self.with_tokenizer(|tokenizer| tokenizer.set_input_stream_closed(true));
    }

    /// Has `owner` feed the parser, which keeps `owner` alive from now on.
    pub(crate) fn set_owner(&self, owner: &IncrementalDocumentParser) {
        self.owner.set(Some(NonNull::from(owner)));
    }

    fn owner(&self) -> Option<&IncrementalDocumentParser> {
        // SAFETY: The parser keeps its owner alive.
        self.owner.get().map(|owner| unsafe { owner.as_ref() })
    }

    /// Changes the encoding of the input on the fly to `new_encoding`, if the parser's owner can, and returns whether
    /// it did.
    fn change_the_encoding_on_the_fly(&self, new_encoding: &str) -> bool {
        self.owner()
            .is_some_and(|owner| owner.change_the_encoding_on_the_fly(new_encoding))
    }

    fn new_run<'a>(&'a self, main_thread: &'a mut MayRunScript<'_>) -> ParserRun<'a> {
        ParserRun {
            parser: self,
            main_thread: main_thread.reborrow(),
        }
    }

    pub(crate) fn pop_all_open_elements(&self, main_thread: &mut MayRunScript<'_>) {
        let mut run = self.new_run(main_thread);
        // SAFETY: The state is live, and its nodes are for the tree host.
        unsafe {
            TreeConstruction::pop_all_open_elements(self.tree_construction(), &DOCUMENT_TREE_HOST, run.host_parser());
        }
    }

    pub(crate) fn run(&self, main_thread: &mut MayRunScript<'_>, mut stop_at_insertion_point: bool) {
        self.stop_parsing.set(false);
        let mut run = self.new_run(main_thread);

        // NB: document.close() leaves the explicit "EOF" character to us when a script that we are executing has
        //     paused the parser. Once such a script is done, the outermost invocation tokenizes up to that character
        //     and finishes.
        let mut finish_script_created_parser = false;

        loop {
            if self.parser_pause_flag.get() {
                break;
            }

            if self.script_created
                && self.script_nesting_level.get() == 0
                && stop_at_insertion_point
                && self.is_input_stream_closed()
                && self.run_the_end_when_parsing_stops.get()
            {
                stop_at_insertion_point = false;
                finish_script_created_parser = true;
            }

            // SAFETY: The state and the tokenizer are live, and the run and the nodes are for the tree host.
            let result = unsafe {
                TreeConstruction::run(
                    self.tree_construction(),
                    &DOCUMENT_TREE_HOST,
                    self.tokenizer(),
                    run.host_parser(),
                    self.scripting_mode != ParserScriptingMode::Disabled,
                    self.allow_declarative_shadow_roots.get(),
                    stop_at_insertion_point,
                )
            };
            if self.with_tree_construction(TreeConstruction::take_stop_parsing_request) {
                self.stop_parsing.set(true);
            }
            match result {
                RunResult::Ok => break,
                RunResult::ExecuteScript => {
                    let script = self
                        .with_tree_construction(TreeConstruction::take_pending_script)
                        .expect("a pending script");
                    self.process_script_end_tag(&mut run.main_thread, node_of(script));
                }
                RunResult::ExecuteSvgScript => {
                    let script = self
                        .with_tree_construction(TreeConstruction::take_pending_svg_script)
                        .expect("a pending SVG script");
                    if self.process_svg_script_end_tag(&mut run.main_thread, node_of(script)) {
                        break;
                    }
                }
                RunResult::ProcessMetaElement => {
                    let element = self
                        .with_tree_construction(TreeConstruction::take_pending_meta_element)
                        .expect("a pending meta element");
                    self.process_meta_element(&run.main_thread, node_of(element));
                }
            }
        }

        self.with_tokenizer(HtmlTokenizer::parser_did_run);

        if finish_script_created_parser && !self.parser_pause_flag.get() {
            self.invoke_post_parse_action(&mut run.main_thread);
        }

        if self.document().document_core().parser() == Some(NonNull::from(self)) {
            schedule_text_fragment_search_after_parser_progress(&mut run.main_thread, self.document());
        }
    }

    pub(crate) fn run_until_completion(&self, main_thread: &mut MayRunScript<'_>, stop_at_insertion_point: bool) {
        self.run_the_end_when_parsing_stops.set(true);
        self.run(main_thread, stop_at_insertion_point);
        if !self.parser_pause_flag.get() {
            self.invoke_post_parse_action(main_thread);
        }
    }

    /// Records the input the parser was created with as the source of its document, and runs the parser on it, then the
    /// post-parse action unless the parser paused.
    pub(crate) fn run_and_record_source(&self, main_thread: &mut MayRunScript<'_>) {
        set_document_source(self.document(), &self.source);
        self.run_until_completion(main_thread, false);
    }

    fn invoke_post_parse_action(&self, main_thread: &mut MayRunScript<'_>) {
        // AD-HOC: A resume from a parser-blocking script also lands here, with the input byte stream still open when
        //         more bytes are on the way. The input retained for a late encoding declaration is only safe to drop
        //         once it closes.
        if self.is_input_stream_closed()
            && !self.notified_owner_of_parsing_complete.replace(true)
            && let Some(owner) = self.owner()
        {
            owner.parsing_complete();
        }
        if self.run_the_end_when_parsing_stops.replace(false) {
            // NB: Runs script.
            the_end::run_the_end(main_thread, self.document().cell(), self);
        }
    }

    fn increment_script_nesting_level(&self) {
        self.script_nesting_level.set(self.script_nesting_level.get() + 1);
    }

    fn decrement_script_nesting_level(&self) {
        let level = self.script_nesting_level.get();
        assert!(level > 0);
        self.script_nesting_level.set(level - 1);
    }

    fn has_pending_parsing_blocking_script(&self) -> bool {
        !self.parsing_fragment && self.pending_parsing_blocking_script().is_some()
    }

    /// The pending parsing-blocking script of the parser's Document.
    fn pending_parsing_blocking_script(&self) -> Option<NodeRef> {
        script::pending_parsing_blocking_script(self.document())
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-incdata
    // -> An end tag whose tag name is "script"
    // NB: The steps after the tree builder popped the script element off the stack of open elements and switched the
    //     insertion mode back. Returns whether the parser is paused.
    fn process_script_end_tag(&self, main_thread: &mut MayRunScript<'_>, script: NodeRef) -> bool {
        // If the active speculative HTML parser is null and the JavaScript execution context stack is empty, then
        // perform a microtask checkpoint.
        // NB: The active speculative HTML parser is null here; start/stop are paired around the pause below.
        (microtask_hooks(main_thread)
            .perform_a_checkpoint_if_no_script_runs
            .get(main_thread))();

        // Let the old insertion point have the same value as the current insertion point.
        self.with_tokenizer(HtmlTokenizer::store_insertion_point);

        // Let the insertion point be just before the next input character.
        self.with_tokenizer(HtmlTokenizer::update_insertion_point);

        // Increment the parser's script nesting level by one.
        self.increment_script_nesting_level();

        // https://w3c.github.io/trusted-types/dist/spec/#setting-slot-values-from-parser
        // Set script's script text value to its child text content.
        script::set_script_text_from_parser(main_thread, script);

        // If the active speculative HTML parser is null, then prepare the script element script. This might cause
        // some script to execute, which might cause new characters to be inserted into the tokenizer, and might cause
        // the tokenizer to output more tokens, resulting in a reentrant invocation of the parser.
        // NB: The active speculative HTML parser is null here (see above).
        script::prepare_script(main_thread, script);

        // Decrement the parser's script nesting level by one.
        self.decrement_script_nesting_level();

        // If the parser's script nesting level is zero, then set the parser pause flag to false.
        if self.script_nesting_level.get() == 0 {
            self.parser_pause_flag.set(false);
        }

        // Let the insertion point have the value of the old insertion point.
        self.with_tokenizer(HtmlTokenizer::restore_insertion_point);

        // At this stage, if the pending parsing-blocking script is not null, then:
        if self.has_pending_parsing_blocking_script() {
            // -> If the script nesting level is not zero:
            if self.script_nesting_level.get() != 0 {
                // Set the parser pause flag to true, and abort the processing of any nested invocations of the
                // tokenizer, yielding control back to the caller. (Tokenization will resume when the caller returns
                // to the "outer" tree construction stage.)
                self.parser_pause_flag.set(true);
                return true;
            }

            // -> Otherwise:
            // NB: The spec's "While the pending parsing-blocking script is not null" loop and the contained "spin the
            //     event loop" step are implemented asynchronously: pause the parser, schedule a resume check, and
            //     yield back to the caller. The remaining steps (4-13) run from resume_after_parser_blocking_script()
            //     when the script is ready.

            // 3. Start the speculative HTML parser for this instance of the HTML parser.
            self.start_the_speculative_html_parser(main_thread);

            self.parser_pause_flag.set(true);
            self.schedule_resume_check();
        }

        self.parser_pause_flag.get()
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-inforeign
    // -> An end tag whose tag name is "script", if the current node is an SVG script element
    // NB: The steps after the tree builder popped the script element off the stack of open elements. Returns whether
    //     the parser is paused.
    fn process_svg_script_end_tag(&self, main_thread: &mut MayRunScript<'_>, script: NodeRef) -> bool {
        // Let the old insertion point have the same value as the current insertion point.
        self.with_tokenizer(HtmlTokenizer::store_insertion_point);

        // Let the insertion point be just before the next input character.
        self.with_tokenizer(HtmlTokenizer::update_insertion_point);

        // Increment the parser's script nesting level by one.
        self.increment_script_nesting_level();

        // Set the parser pause flag to true.
        // INTEROP: Other engines run an SVG script like an HTML script, which leaves the flag alone, so that what it
        //          writes with document.write() is parsed right away.

        // https://w3c.github.io/trusted-types/dist/spec/#setting-slot-values-from-parser
        // Set script's script text value to its child text content.
        script::set_script_text_from_parser(main_thread, script);

        // If the active speculative HTML parser is null and the user agent supports SVG, then Process the SVG script
        // element according to the SVG rules. [SVG]
        // NB: The active speculative HTML parser is null here. SVG defines the SVG script element as equivalent to the
        //     HTML script element, so it is prepared as one.
        script::prepare_script(main_thread, script);

        // Decrement the parser's script nesting level by one.
        self.decrement_script_nesting_level();

        // If the parser's script nesting level is zero, then set the parser pause flag to false.
        if self.script_nesting_level.get() == 0 {
            self.parser_pause_flag.set(false);
        }

        // Let the insertion point have the value of the old insertion point.
        self.with_tokenizer(HtmlTokenizer::restore_insertion_point);

        // NB: If the SVG script registered itself as a pending parsing-blocking script (external fetch in flight),
        //     pause the parser and schedule a resume check. The parser will resume from
        //     resume_after_parser_blocking_script() when the fetch completes.
        if self.has_pending_parsing_blocking_script() {
            // AD-HOC: Start the speculative HTML parser while the script blocks the parser, as for an HTML script.
            if self.script_nesting_level.get() == 0 {
                self.start_the_speculative_html_parser(main_thread);
            }
            self.parser_pause_flag.set(true);
            self.schedule_resume_check();
        }

        self.parser_pause_flag.get()
    }

    /// Checks whether the parser can resume after a parser-blocking script once the script is ready, if the parser is
    /// paused for one.
    pub(super) fn schedule_resume_check(&self) {
        if self.resume_check_pending.get() || !self.parser_pause_flag.get() {
            return;
        }
        self.resume_check_pending.set(true);
        // SAFETY: The parser is a live cell, and no task outlives the heap.
        let parser = unsafe { ForeignCellRoot::new(NonNull::from(self).cast()) };
        CoreEventLoop::current().deferred_invoke_local(move || {
            // SAFETY: The root was made from the parser, and keeps it alive.
            let parser = unsafe { parser.cell().cast::<Self>().as_ref() };
            // SAFETY: The event loop runs the invocation, while no code holds a read handle to the DOM.
            unsafe { parser.run_deferred_resume_check() };
        });
    }

    /// # Safety
    ///
    /// Only the event loop can call this.
    unsafe fn run_deferred_resume_check(&self) {
        // SAFETY: Guaranteed by the caller.
        self.run_resume_check(&mut unsafe { may_run_script() });
    }

    fn run_resume_check(&self, main_thread: &mut MayRunScript<'_>) {
        self.resume_check_pending.set(false);
        (microtask_hooks(main_thread)
            .perform_a_checkpoint_outside_of_script
            .get(main_thread))();
        self.resume_after_parser_blocking_script(main_thread);
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-incdata
    // NB: Async equivalent of "spin the event loop until ... ready to be parser-executed" from the per-iteration block
    //     of the "text" insertion mode (steps 4-13). Driven by schedule_resume_check().
    fn resume_after_parser_blocking_script(&self, main_thread: &mut MayRunScript<'_>) {
        if !self.parser_pause_flag.get() {
            return;
        }
        if self.aborted.get() || self.stop_parsing.get() {
            return;
        }

        // NB: The spec reaches the steps below only from the "text" insertion mode's script end-tag handling, at
        //     script-nesting level zero: While the level is nonzero (parser is being re-entered from a running script)
        //     that handling instead sets the parser pause flag and yields, leaving the pending script to the outer
        //     tree-construction stage. This async continuation is a deferred invocation, and a nested event-loop spin
        //     under a running script (sync XHR send) pumps those. So it can fire while a script is still executing;
        //     e.g. the one that wrote the pending script with document.write(). Yield the same way: Leave the parser
        //     paused, and let whatever ran the script (script end-tag handling, or tail of this method) re-schedule
        //     the check once the nesting level is back to zero. Gecko does the same in
        //     nsHtml5TreeOpExecutor::RunFlushLoop, which defers through ContinueParsingDocumentAfterCurrentScript
        //     while IsScriptExecuting; Blink/WebKit instead assert !IsExecutingScript() in
        //     HTMLDocumentParser::NotifyScriptLoaded and in HTMLScriptRunner's executeScriptsWaitingForLoad, since
        //     their sync XHR blocks without running tasks.
        if self.script_nesting_level.get() != 0 {
            return;
        }

        // 5. If the parser's Document has a style sheet that is blocking scripts or the script's ready to be
        //    parser-executed is false: spin the event loop until the parser's Document has no style sheet that is
        //    blocking scripts and the script's ready to be parser-executed becomes true.
        // NB: The async equivalent: return without taking the script; schedule_resume_check() re-fires this method
        //     when the relevant state changes.
        let Some(pending_script) = self.pending_parsing_blocking_script() else {
            return;
        };
        let document = self.document();
        if script::has_a_style_sheet_that_is_blocking_scripts(document)
            || !script::is_ready_to_be_parser_executed(main_thread, pending_script)
        {
            return;
        }

        // 3. Start the speculative HTML parser for this instance of the HTML parser.
        // NB: Done at the pause point in the corresponding insertion-mode handler, so that speculation runs during the
        //     wait.

        // 4. Block the tokenizer for this instance of the HTML parser, such that the event loop will not run tasks
        //    that invoke the tokenizer.
        // NB: No-op: pausing is expressed by returning from run() and the parser pause flag, not a tokenizer-level
        //     block flag.

        // 6. If this parser has been aborted in the meantime, return.
        if self.aborted.get() {
            return;
        }

        // 7. Stop the speculative HTML parser for this instance of the HTML parser.
        self.stop_the_speculative_html_parser();

        // 8. Unblock the tokenizer for this instance of the HTML parser, such that tasks that invoke the tokenizer can
        //    again be run.
        // NB: No-op, see step 4.

        // 9. Let the insertion point be just before the next input character.
        self.with_tokenizer(HtmlTokenizer::update_insertion_point);

        // 10. Increment the parser's script nesting level by one (it should be zero before this step, so this sets it
        //     to one).
        assert_eq!(self.script_nesting_level.get(), 0);
        self.increment_script_nesting_level();

        // NB: Step 8 unblocked the tokenizer above. Our async "spin the event loop" implementation uses the parser
        //     pause flag to yield while waiting for the pending script, so clear it before executing the script. This
        //     allows document.write() calls made by the script to synchronously re-enter the parser up to the
        //     insertion point.
        self.parser_pause_flag.set(false);

        // 1. Let the script be the pending parsing-blocking script.
        let script = script::pending_parsing_blocking_script(document)
            .expect("the document has a pending parsing-blocking script");

        // 2. Set the pending parsing-blocking script to null.
        script::set_pending_parsing_blocking_script(main_thread, document, None);

        // 11. Execute the script element the script.
        script::execute_script(main_thread, script);

        // 12. Decrement the parser's script nesting level by one.
        self.decrement_script_nesting_level();

        // If the parser's script nesting level is zero (which it always should be at this point), then set the parser
        // pause flag to false.
        assert_eq!(self.script_nesting_level.get(), 0);
        self.parser_pause_flag.set(false);

        // 13. Let the insertion point be undefined again.
        self.with_tokenizer(HtmlTokenizer::undefine_insertion_point);

        // NB: The spec's loop would handle the next pending parsing-blocking script before continuing normal
        //     tokenization. In this async implementation, pause again and resume when that next script is ready.
        if self.has_pending_parsing_blocking_script() {
            self.parser_pause_flag.set(true);
            self.schedule_resume_check();
            return;
        }

        // NB: The spec's "While the pending parsing-blocking script is not null" iteration is realized by run()
        //     pausing again on the next </script> end tag if the executed script set up a new pending blocking script
        //     (e.g. via document.write).
        self.run(main_thread, false);

        // AD-HOC: The spec converts input bytes as the tokenizer consumes them, so a declaration can still re-encode
        //         anything unconsumed. IncrementalDocumentParser pushes decoded characters instead and withholds bytes
        //         whose encoding is still in question while the tokenizer is stopped; this hands them over, and can
        //         pause us again.
        if !self.parser_pause_flag.get()
            && let Some(owner) = self.owner()
        {
            // NB: Runs script.
            owner.feed_parser(main_thread);
        }

        if self.parser_pause_flag.get() {
            return;
        }

        self.invoke_post_parse_action(main_thread);
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-inhead
    // -> A start tag whose tag name is "meta"
    fn process_meta_element(&self, main_thread: &MainThread<'_>, element: NodeRef) {
        // If the active speculative HTML parser is null:
        if self.has_active_speculative_html_parser() {
            return;
        }

        // NB: Both steps below require tentative confidence.
        if !self.can_change_encoding_from_meta() {
            return;
        }

        let new_encoding = {
            let element = element
                .read(main_thread)
                .as_element()
                .expect("a meta element is an element");

            // 1. If the element has a charset attribute, and getting an encoding from its value results in an encoding,
            //    and the confidence is currently tentative, then change the encoding to the resulting encoding.
            // INTEROP: A charset attribute takes precedence over http-equiv even when its label is invalid.
            if let Some(charset) = attribute(element, ak::fly_string_raw!("charset")) {
                standardized_encoding(&label_bytes(charset.units()))
            } else {
                // 2. Otherwise, if the element has an http-equiv attribute whose value is an ASCII case-insensitive match
                //    for "Content-Type", and the element has a content attribute, and applying the algorithm for extracting
                //    a character encoding from a meta element to that attribute's value returns an encoding, and the
                //    confidence is currently tentative, then change the encoding to the extracted encoding.
                let Some(http_equiv) = attribute_in_no_namespace(element, ak::fly_string_raw!("http-equiv")) else {
                    return;
                };
                if !http_equiv.units().eq_ignore_ascii_case("content-type") {
                    return;
                }
                let Some(content) = attribute(element, ak::fly_string_raw!("content")) else {
                    return;
                };
                let content = String::from_utf16_lossy(&code_units(content.units()).collect::<Vec<u16>>());
                extract_character_encoding_from_meta_element(content.as_bytes())
            }
        };
        if let Some(new_encoding) = new_encoding {
            self.change_the_encoding(new_encoding);
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#change-the-encoding
    fn change_the_encoding(&self, mut new_encoding: &'static str) {
        assert_eq!(self.encoding_confidence.get(), EncodingConfidence::Tentative);

        let current_encoding = self
            .document
            .document_object()
            .encoding()
            .expect("the document has an encoding");

        // 1. If the encoding that is already being used to interpret the input stream is UTF-16BE/LE, then set the
        //    confidence to certain and return. The new encoding is ignored; if it was anything but the same encoding,
        //    then it would be clearly incorrect.
        if current_encoding == "UTF-16BE" || current_encoding == "UTF-16LE" {
            self.encoding_confidence.set(EncodingConfidence::Certain);
            return;
        }

        // 2. If the new encoding is UTF-16BE/LE, then change it to UTF-8.
        if new_encoding == "UTF-16BE" || new_encoding == "UTF-16LE" {
            new_encoding = "UTF-8";
        }

        // 3. If the new encoding is x-user-defined, then change it to windows-1252.
        if new_encoding == "x-user-defined" {
            new_encoding = "windows-1252";
        }

        // 4. If the new encoding is identical or equivalent to the encoding that is already being used to interpret
        //    the input stream, then set the confidence to certain and return. This happens when the encoding
        //    information found in the file matches what the encoding sniffing algorithm determined to be the encoding,
        //    and in the second pass through the parser if the first pass found that the encoding sniffing algorithm
        //    described in the earlier section failed to find the right encoding.
        if current_encoding == new_encoding {
            self.encoding_confidence.set(EncodingConfidence::Certain);
            return;
        }

        // 5. If all the bytes up to the last byte converted by the current decoder have the same Unicode
        //    interpretations in both the current encoding and the new encoding, and if the user agent supports
        //    changing the converter on the fly, then the user agent may change to the new converter for the encoding
        //    on the fly. Set the document's character encoding and the encoding used to convert the input stream to
        //    the new encoding, set the confidence to certain, and return.
        if self.change_the_encoding_on_the_fly(new_encoding) {
            self.encoding_confidence.set(EncodingConfidence::Certain);
            return;
        }

        // FIXME: 6. Otherwise, restart the navigate algorithm, with historyHandling set to "replace" and other inputs
        //           kept the same, but this time skip the encoding sniffing algorithm and instead just set the encoding
        //           to the new encoding and the confidence to certain. Whenever possible, this should be done without
        //           actually contacting the network layer (the bytes should be re-parsed from memory), even if, e.g.,
        //           the document is marked as not being cacheable. If this is not possible and contacting the network
        //           layer would involve repeating a request that uses a method other than `GET`, then instead set the
        //           confidence to certain and ignore the new encoding. The resource will be misinterpreted. User agents
        //           may notify the user of the situation, to aid in application development.
        self.encoding_confidence.set(EncodingConfidence::Certain);
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#abort-a-parser
    pub(crate) fn abort(&self, main_thread: &mut MayRunScript<'_>, update_readiness: bool) {
        // 1. Assert: the parser's aborted is false.
        assert!(!self.aborted.get());

        // 2. Set the parser's aborted to true.
        self.aborted.set(true);
        if update_readiness {
            the_end::abort(main_thread, self.document().cell());
        } else {
            script::discard_scripts_waiting_for_parsing(main_thread, self.document());
        }

        // 3. Throw away any pending content in the input stream, and discard any future content that would have been
        //    added to it.
        self.with_tokenizer(HtmlTokenizer::abort);

        // 4. Stop the speculative HTML parser for this HTML parser.
        self.stop_the_speculative_html_parser();
        the_end::discard_speculative_preloads(self.document().cell());

        // FIXME: 5. Flush pending text.

        // FIXME: 6. If the parser's fragment context element is non-null (fragment case):
        //           1. For each script element script of the stack of open elements, set script's already started to
        //              true, its parser document to null, and its intended document to null.
        //           2. If the parser's Document's pending parsing-blocking script is non-null, then unblock rendering
        //              on it, and set the parser's Document's pending parsing-blocking script to null.
        //           3. For each script of the parser's Document's list of scripts that will execute when the document
        //              has finished parsing, unblock rendering on script.

        // 7. If updateReadiness is true, then update the current document readiness to "interactive".
        if update_readiness {
            the_end::update_the_current_document_readiness(
                main_thread,
                self.document().cell(),
                DocumentReadyState::Interactive,
            );
        }

        // 8. Repeatedly pop the current node off the stack of open elements until it is empty.
        self.pop_all_open_elements(main_thread);

        // 9. If updateReadiness is true, then update the current document readiness to "complete".
        if update_readiness {
            the_end::update_the_current_document_readiness(
                main_thread,
                self.document().cell(),
                DocumentReadyState::Complete,
            );
        }

        // NB: Run Job delays the service worker jobs of a document until it has dispatched DOMContentLoaded, which the
        //     document of an aborted parser does not do.
        the_end::release_service_worker_jobs(main_thread, self.document().cell());
    }
}

/// https://html.spec.whatwg.org/multipage/dom.html#active-parser
pub(crate) fn active_parser(document: NodeRef) -> Option<NonNull<HtmlParser>> {
    document.document_core().parser().filter(|parser| {
        // SAFETY: The document keeps its parser alive.
        let parser = unsafe { parser.as_ref() };
        !parser.is_aborted()
            && (!parser.is_stopped() || script::first_script_to_execute_when_parsing_has_finished(document).is_some())
    })
}

pub(crate) fn set_document_encoding(document: NodeRef, encoding: &str) {
    document
        .document_core()
        .set_encoding(ak::Utf16String::from_ascii(encoding.as_bytes()));
}

/// https://dom.spec.whatwg.org/#concept-document-mode
pub(crate) fn set_document_mode(main_thread: &mut MainThread<'_>, document: NodeRef, mode: QuirksMode) {
    let core = document.document_core();
    if core.mode() == mode {
        return;
    }
    core.set_mode(mode);

    // Quirks mode changes how id and class selectors match, so cached query results must not survive it.
    bump_dom_tree_version(main_thread, document);

    // The data that new elements can adopt holds declarations of style attributes parsed in the old mode.
    drop_shared_element_data(main_thread, document);

    document_mode_changed(document);
}

pub(crate) fn set_document_source(document: NodeRef, source: &ak::Utf16String) {
    // SAFETY: The document and the string are live.
    unsafe { web_html_parser_set_document_source(document.cell(), source.raw_identity()) };
}

fn scripting_mode_for(main_thread: &mut MainThread<'_>, document: NodeRef) -> ParserScriptingMode {
    match hooks::scripting_is_disabled(main_thread, document) {
        true => ParserScriptingMode::Disabled,
        false => ParserScriptingMode::Normal,
    }
}

/// Creates a parser of `document` whose input stream is open, and empty, and associates it with the document.
pub(crate) fn create_parser_with_open_input_stream(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    encoding_confidence: EncodingConfidence,
) -> NonNull<HtmlParser> {
    let scripting_mode = scripting_mode_for(main_thread, document);
    HtmlParser::create(
        main_thread,
        document,
        HtmlParserKind::WithOpenInputStream,
        scripting_mode,
        CodeUnits::default(),
        ak::Utf16String::default(),
        encoding_confidence,
    )
}

/// Creates a parser of `document` whose input is `input`, the bytes of a resource, and associates it with the document.
pub(crate) fn create_parser_with_uncertain_encoding(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    input: &[u8],
    transport_layer_charset: Option<&str>,
) -> NonNull<HtmlParser> {
    let (encoding, confidence) = if let Some(encoding) = document.document_object().encoding() {
        (encoding, EncodingConfidence::Certain)
    } else {
        let sniffed = sniff_encoding_of_document(
            main_thread,
            document,
            input,
            transport_layer_charset.map(str::as_bytes),
            None,
        );
        (sniffed.encoding, sniffed.confidence)
    };

    let decoder = Encoding::for_label(encoding.as_bytes()).expect("the encoding is one of the Encoding Standard");
    let (decoded, _, _) = decoder.decode(input);
    let source = ak::Utf16String::from_utf8(&decoded);
    let scripting_mode = scripting_mode_for(main_thread, document);
    let parser = HtmlParser::create(
        main_thread,
        document,
        HtmlParserKind::WithInput,
        scripting_mode,
        CodeUnits::from(Utf16View::from(source.as_units())),
        source,
        confidence,
    );
    set_document_encoding(document, encoding);
    parser
}

/// Creates a parser as create_parser_with_uncertain_encoding() does, for a resource whose transport layer specifies no
/// character encoding.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_parser_create_with_uncertain_encoding(
    document: EntryNode<'_>,
    input: ak::Span<'_, u8>,
) -> NonNull<HtmlParser> {
    let (mut main_thread, document) = document.enter();
    create_parser_with_uncertain_encoding(&mut main_thread, document, input.as_slice(), None)
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#script-created-parser
pub(crate) fn create_script_created_parser(main_thread: &mut MainThread<'_>, document: NodeRef) -> NonNull<HtmlParser> {
    let scripting_mode = scripting_mode_for(main_thread, document);
    let parser = HtmlParser::create(
        main_thread,
        document,
        HtmlParserKind::ScriptCreated,
        scripting_mode,
        CodeUnits::default(),
        ak::Utf16String::default(),
        EncodingConfidence::Irrelevant,
    );
    // SAFETY: The document keeps its parser alive.
    unsafe { parser.as_ref() }.allow_declarative_shadow_roots.set(
        document
            .document_core()
            .has_loading_flag(DocumentLoadingFlag::AllowDeclarativeShadowRoots),
    );
    parser
}

/// The namespace of tree construction that `namespace` is.
fn namespace_for_tree_construction(namespace: Option<&FlyStringField>) -> RustFfiHtmlNamespace {
    match namespace.map(FlyStringField::raw_identity) {
        Some(ak::fly_string_raw!("http://www.w3.org/1999/xhtml")) => RustFfiHtmlNamespace::Html,
        Some(ak::fly_string_raw!("http://www.w3.org/1998/Math/MathML")) => RustFfiHtmlNamespace::MathMl,
        Some(ak::fly_string_raw!("http://www.w3.org/2000/svg")) => RustFfiHtmlNamespace::Svg,
        _ => RustFfiHtmlNamespace::Other,
    }
}

/// The namespace of tree construction that the attribute namespace `namespace` is.
fn attribute_namespace_for_tree_construction(namespace: Option<&FlyStringField>) -> RustFfiHtmlAttributeNamespace {
    match namespace.map(FlyStringField::raw_identity) {
        None => RustFfiHtmlAttributeNamespace::None,
        Some(ak::fly_string_raw!("http://www.w3.org/1999/xlink")) => RustFfiHtmlAttributeNamespace::XLink,
        Some(ak::fly_string_raw!("http://www.w3.org/XML/1998/namespace")) => RustFfiHtmlAttributeNamespace::Xml,
        Some(ak::fly_string_raw!("http://www.w3.org/2000/xmlns/")) => RustFfiHtmlAttributeNamespace::Xmlns,
        Some(_) => RustFfiHtmlAttributeNamespace::Other,
    }
}

/// Initializes the tree construction stage of the parser for the HTML fragment parsing algorithm, with the stack of
/// open elements holding just `root`, whose insertions go to `root_insertion_target`, and the fragment context element
/// `context`, of a document in the quirks mode `document_quirks_mode`.
/// https://html.spec.whatwg.org/multipage/parsing.html#parsing-html-fragments
fn begin_fragment(
    main_thread: &MainThread<'_>,
    parser: &HtmlParser,
    root: NodeRef,
    root_insertion_target: NodeRef,
    context: NodeRef,
    document_quirks_mode: QuirksMode,
) {
    // 19. Set the HTML parser's form element pointer to the nearest node to context that is a form element (going
    //     straight up the ancestor chain, and including the element itself, if it is a form element), if any. (If
    //     there is no such form element, the form element pointer keeps its initial value, null.)
    let form_element = core::iter::successors(Some(context), |node| node.parent())
        .find(|node| node.class_id() == NodeClassId::HTMLFormElement);

    // 17. Create a start tag token whose name is the local name of context and whose attributes are the attributes of
    //     context.
    let element = context
        .read(main_thread)
        .as_element()
        .expect("the fragment context is an element");
    let context_namespace = namespace_for_tree_construction(element.namespace());
    let context_namespace_uri = match (context_namespace, element.namespace()) {
        (RustFfiHtmlNamespace::Other, Some(namespace)) => Some(code_units(namespace.units()).collect()),
        _ => None,
    };
    let context_attributes = element
        .attributes()
        .iter()
        .map(|attribute| TreeAttribute {
            local_name: attribute.name().local_name().to_fly_string().into(),
            prefix: attribute.name().parts().prefix().map(|prefix| prefix.units().into()),
            namespace_: attribute_namespace_for_tree_construction(attribute.name().namespace()),
            value: attribute.value().units().into(),
        })
        .collect();

    parser.with_tree_construction(|tree_construction| {
        parser.with_tokenizer(|tokenizer| {
            tree_construction.begin_fragment(
                tokenizer,
                parser.scripting_mode == ParserScriptingMode::Disabled,
                FragmentToParse {
                    root: tree_node(root),
                    root_insertion_target: tree_node(root_insertion_target),
                    context_element: tree_node(context),
                    context_namespace,
                    context_namespace_uri,
                    context_local_name: element.local_name().to_fly_string().into(),
                    context_attributes,
                    document_quirks_mode,
                    allow_declarative_shadow_roots: parser.allow_declarative_shadow_roots.get(),
                    form_element: form_element.map(tree_node),
                },
            );
        });
    });
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#parse-html-from-a-string
pub(crate) fn parse_html_from_a_string(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    html: &ak::Utf16String,
    configuration: Option<Box<SanitizerConfiguration>>,
) {
    // 1. Set document's type to "html".
    document.document_core().add_flags(DOCUMENT_IS_HTML_DOCUMENT);

    // OPTIMIZATION: Simple markup builds the document directly, without a parser.
    // NB: This does not sanitize, so it is never used with a sanitizer configuration.
    if configuration.is_none() && fragment_fast_path::try_parse_document(main_thread, document, html.as_units().into())
    {
        set_document_source(document, html);
        return;
    }

    // 2. Let parser be a new HTML parser whose allow declarative shadow roots is document's allow declarative shadow
    //    roots and parser sanitizer configuration is configuration, associated with document.
    // 3. Place html into the input stream for parser. The encoding confidence is irrelevant.
    let scripting_mode = scripting_mode_for(main_thread, document);
    let parser = HtmlParser::create(
        main_thread,
        document,
        HtmlParserKind::WithInput,
        scripting_mode,
        CodeUnits::from(Utf16View::from(html.as_units())),
        html.clone(),
        EncodingConfidence::Irrelevant,
    );
    set_document_encoding(document, "UTF-8");
    // SAFETY: The document keeps its parser alive.
    let parser = unsafe { parser.as_ref() };
    parser.set_allow_declarative_shadow_roots(
        document
            .document_core()
            .has_loading_flag(DocumentLoadingFlag::AllowDeclarativeShadowRoots),
    );
    if let Some(configuration) = configuration {
        parser.set_sanitizer_configuration(configuration);
    }

    // 4. Start parser and let it run until it has consumed all the characters just inserted into the input stream.
    parser.run_and_record_source(main_thread);
}

/// A new document for the nodes that a parser makes, with the page and the relevant global object of
/// `associated_document`.
pub(crate) fn create_document_for_fragment_parsing(
    main_thread: &mut MayRunScript<'_>,
    associated_document: NodeRef,
) -> NodeRef {
    // SAFETY: The associated document is live, and C++ gives a live document.
    unsafe {
        NodeRef::from_cell(
            web_dom_document_create_for_fragment_parsing(main_thread, associated_document.cell()).as_ref(),
            main_thread,
        )
    }
}

/// https://html.spec.whatwg.org/multipage/parsing.html#parsing-html-fragments
/// NB: `target` is an Element or a DocumentFragment, and `allow_fast_path` whether the fragment fast path may make the
///     nodes.
pub(crate) fn parse_html_fragment(
    main_thread: &mut MayRunScript<'_>,
    target: NodeRef,
    input: Utf16View<'_>,
    allow_declarative_shadow_roots: bool,
    scripting_mode: ParserScriptingMode,
    allow_fast_path: bool,
    configuration: Option<Box<SanitizerConfiguration>>,
) -> NodeRef {
    let has_configuration = configuration.is_some();
    let document = target.document();

    // NB: Steps 1 to 21 are in parse_html_fragment_without_adopting().
    let fragment = parse_html_fragment_without_adopting(
        main_thread,
        target,
        input,
        allow_declarative_shadow_roots,
        scripting_mode,
        allow_fast_path,
        configuration,
    );

    // 22. Adopt fragment into target's node document.
    // NB: Without a sanitizer configuration, the fragment is already in the target's node document.
    if has_configuration {
        adopt(main_thread, fragment, document);
    }

    // 23. Return fragment.
    fragment
}

/// Steps 1 to 21 of parsing HTML fragments. With a sanitizer configuration, the fragment is in a temporary document until
/// the caller adopts it.
pub(crate) fn parse_html_fragment_without_adopting(
    main_thread: &mut MayRunScript<'_>,
    target: NodeRef,
    input: Utf16View<'_>,
    allow_declarative_shadow_roots: bool,
    mut scripting_mode: ParserScriptingMode,
    allow_fast_path: bool,
    configuration: Option<Box<SanitizerConfiguration>>,
) -> NodeRef {
    let has_configuration = configuration.is_some();

    // 1. Assert: scriptingMode is either Inert or Fragment.
    assert!(matches!(
        scripting_mode,
        ParserScriptingMode::Inert | ParserScriptingMode::Fragment
    ));

    // 2. Let context be target if target is an Element; otherwise target's host.
    // 3. Assert: context is non-null.
    let context = match target.is_element() {
        true => target,
        false => target.host().expect("the target has a host"),
    };

    // OPTIMIZATION: A validated subset of in-body fragments can be constructed directly from input spans.
    // NB: The fast path does not sanitize, so it is never used with a sanitizer configuration.
    if allow_fast_path
        && !has_configuration
        && target.is_element()
        && let Some(fragment) = fragment_fast_path::try_parse_html_fragment(main_thread, context, input)
    {
        return fragment;
    }

    // 4. Let document be a Document node whose type is "html".
    // 5. Let contextDocument be context's node document.
    let context_document = context.document();

    // OPTIMIZATION: Without a sanitizer configuration, the parser uses the context document directly, see below. When
    //               sanitizing, the nodes are created in a new document instead, so that elements that the sanitizer
    //               removes are never created in the context document, where their creation could have side effects.
    // 6. If contextDocument is in quirks mode, then set document's mode to "quirks".
    // 7. Otherwise, if contextDocument is in limited-quirks mode, then set document's mode to "limited-quirks".
    let document = match has_configuration {
        false => context_document,
        true => {
            let document = create_document_for_fragment_parsing(main_thread, context_document);
            document.document_core().add_flags(DOCUMENT_IS_HTML_DOCUMENT);
            set_document_mode(main_thread, document, context_document.document_core().mode());
            document
        }
    };

    let context_document_mode = context_document.document_core().mode();

    // 8. If contextDocument's scripting is disabled, then set scriptingMode to Disabled.
    if hooks::scripting_is_disabled(main_thread, context_document) {
        scripting_mode = ParserScriptingMode::Disabled;
    }

    // 9. Create a new HTML parser whose parser sanitizer configuration is configuration, allow declarative shadow roots
    //    is allowDeclarativeShadowRoots, scripting mode is scriptingMode, and fragment context element is context, and
    //    associate it with document.
    // OPTIMIZATION: Without a sanitizer configuration, use the context document directly while keeping the parser
    //               detached from its document parser state. The detached root below supplies the temporary
    //               tree-builder state, while all output nodes are created for their final document. This avoids
    //               initializing a complete Document for every fragment.
    // NB: The parser takes its fragment context element as it begins the fragment, below.
    // NB: The input is placed into the input stream here already, see step 20.
    let parser = HtmlParser::create(
        main_thread,
        document,
        HtmlParserKind::Fragment,
        scripting_mode,
        CodeUnits::from(input),
        ak::Utf16String::default(),
        EncodingConfidence::Irrelevant,
    );
    // NB: Nothing else keeps the parser alive while the algorithm runs.
    // SAFETY: The parser is a live cell of the heap of the main thread, and the root is dropped before this returns.
    let _parser_root = unsafe { ForeignCellRoot::new(parser.cast()) };
    // SAFETY: The root keeps the parser alive.
    let parser = unsafe { parser.as_ref() };
    parser
        .allow_declarative_shadow_roots
        .set(allow_declarative_shadow_roots);

    // 10. Set the state of the HTML parser's tokenization stage as follows, switching on context:
    // NB: The parser does this when it begins the fragment, see below.

    // 11. Let root be the result of creating an element given document, "html", the HTML namespace, null, null, false,
    //     and the result of looking up a custom element registry given target.
    // AD-HOC: A template element target takes a null registry, as its contents go into a template contents owner
    //         document, which has none. This matches other engines.
    let registry = match target.class_id().is_a(NodeClassId::HTMLTemplateElement) {
        true => ElementRegistry::Other(None),
        false => ElementRegistry::look_up(document, target),
    };
    let root = with_qualified_name(
        main_thread,
        &ak::fly_string!("html"),
        None,
        Some(&namespace::HTML),
        |main_thread, name| create_an_element(main_thread, document, name, None, false, registry),
    );

    // 12. Append root to document.
    // OPTIMIZATION: Keep the root detached. It is only a sentinel for the tree builder, whose root insertions are
    //               redirected to the output fragment.

    // 13. Set up the HTML parser's stack of open elements so that it contains just the single element root.
    // 14. Let fragment be the result of creating a document fragment given document if configuration is non-null;
    //     otherwise target's node document.
    let fragment_document = match has_configuration {
        true => document,
        false => target.document(),
    };
    let fragment = create_document_fragment(main_thread, fragment_document);

    // 15. Set the parser's insertion target redirection map[root] to (fragment, null).
    // 16. If context is a template element, then push "in template" onto the stack of template insertion modes so that
    //     it is the new current template insertion mode.
    // 17. Create a start tag token whose name is the local name of context and whose attributes are the attributes of
    //     context. Let this start tag token be the start tag token of context; e.g. for the purposes of determining if
    //     it is an HTML integration point.
    // 18. Reset the parser's insertion mode appropriately.
    // NOTE: The parser will reference its fragment context element as part of that algorithm.
    // 19. Set the HTML parser's form element pointer to the nearest node to context that is a form element (going
    //     straight up the ancestor chain, and including the element itself, if it is a form element), if any. (If there
    //     is no such form element, the form element pointer keeps its initial value, null.)
    // NB: The parser does steps 13 and 15 to 19 as it begins the fragment.
    begin_fragment(main_thread, parser, root, fragment, context, context_document_mode);

    // NB: The parser takes its parser sanitizer configuration once its state has been initialized for the fragment.
    if let Some(configuration) = configuration {
        parser.set_sanitizer_configuration(configuration);
    }

    // 20. Place the input into the input stream for the HTML parser just created. The encoding confidence is irrelevant.
    // NB: The input was supplied when creating the parser above.
    // 21. Start the HTML parser and let it run until it has consumed all the characters just inserted into the input
    //     stream.
    parser.run_until_completion(main_thread, false);

    fragment
}

/// https://html.spec.whatwg.org/multipage/parsing.html#parsing-html-fragments
///
/// # Safety
///
/// `target` must be live, `input` must name as many live code units as its length says, and the call must be made on
/// the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_parse_html_fragment(
    target: EntryNode<'_>,
    input: RustFfiHtmlUtf16View,
    allow_declarative_shadow_roots: bool,
    scripting_mode: ParserScriptingMode,
    allow_fast_path: bool,
) -> NonNull<NodeCell> {
    let (mut main_thread, target) = target.enter_to_run_script();
    let fragment = parse_html_fragment(
        &mut main_thread,
        target,
        // SAFETY: Guaranteed by the caller.
        unsafe { utf16_view_from_ffi(input) },
        allow_declarative_shadow_roots,
        scripting_mode,
        allow_fast_path,
        None,
    );
    NonNull::from(fragment.cell())
}

/// Steps 3 to 6 of the createContextualFragment() method steps, given `node`: the element that is the context of the
/// fragment.
/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-range-createcontextualfragment
pub(crate) fn context_element_of_contextual_fragment(main_thread: &mut MayRunScript<'_>, node: NodeRef) -> NodeRef {
    // 3. Let element be null.
    // 4. If node implements Element, set element to node.
    // 5. Otherwise, if node implements Text or Comment, set element to node's parent element.
    let element = if node.is_element() {
        Some(node)
    } else if node.class_id().is_a(NodeClassId::Text) || node.class_id().is_a(NodeClassId::Comment) {
        node.parent().filter(|parent| parent.is_element())
    } else {
        None
    };

    // 6. If element is null or all of the following are true:
    //    - element's node document is an HTML document;
    //    - element's local name is "html"; and
    //    - element's namespace is the HTML namespace,
    //    then set element to the result of creating an element given node's node document, "body", and the HTML
    //    namespace.
    element
        .filter(|element| {
            element.class_id() != NodeClassId::HTMLHtmlElement || !element.document_core().is_html_document()
        })
        .unwrap_or_else(|| create_body_element(main_thread, node.document(), None))
}

/// Runs the parser until it runs out of input or pauses.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_parser_run(parser: &HtmlParser) {
    // SAFETY: C++ calls this on the main thread, while no code holds a read handle to the DOM.
    parser.run(&mut unsafe { may_run_script() }, false);
}

/// Records the input the parser was created with as the source of its document, and runs the parser on it, then the
/// post-parse action unless the parser paused.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_parser_run_and_record_source(parser: &HtmlParser) {
    // SAFETY: C++ calls this on the main thread, while no code holds a read handle to the DOM.
    parser.run_and_record_source(&mut unsafe { may_run_script() });
}

/// https://html.spec.whatwg.org/multipage/parsing.html#abort-a-parser
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_parser_abort(parser: &HtmlParser, update_readiness: bool) {
    // SAFETY: C++ calls this on the main thread, while no code holds a read handle to the DOM.
    parser.abort(&mut unsafe { may_run_script() }, update_readiness);
}

/// A state of a parser that C++ asks whether it holds, see [`rust_html_parser_flag`].
/// NB: Laid out as HtmlParserFlag in HTML/Parser/HTMLParser.cpp.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(dead_code, reason = "C++ constructs the variants")]
pub enum HtmlParserFlag {
    Aborted,
    Stopped,
}

/// Whether the parser holds `flag`.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_parser_flag(parser: &HtmlParser, flag: HtmlParserFlag) -> bool {
    match flag {
        HtmlParserFlag::Aborted => parser.aborted.get(),
        HtmlParserFlag::Stopped => parser.stop_parsing.get(),
    }
}
