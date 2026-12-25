/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The commands of WebDriver that a page runs without the process around it, https://w3c.github.io/webdriver/#endpoints

use core::ffi::c_void;
use std::rc::Rc;

use ak::{Span, Utf16String};
use libjs_rust::api::{EmbedderCell, Gc, PropertyKey, Root, Trace, Utf16View, Value, Vm};
use liburl_rust::url::ExcludeFragment;
use libweb_rust::computed_style_read::computed_style_map;
use libweb_rust::dom::attributes::element_get_attribute;
use libweb_rust::dom::bindings::{self as dom_bindings, ElementNamePart};
use libweb_rust::dom::cssom_view::element_bounding_client_rect;
use libweb_rust::typed_om::property_from_name;
use libweb_rust::webdriver;

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_node::{DomNode, wrap_node_in_realm};
use crate::bindings::interface::with_temporary_execution_context;
use crate::bindings::promise::{pending_steps, run_pending_steps};
use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;
use crate::dom::document_or_shadow_root::active_element_of;
use crate::html::html_insertion::{fragment_serializing_algorithm_steps, is_in_xml_document};
use crate::html::navigable::CppBrowsingContext;
use crate::infra::json::utf16_string_of_utf8;
use crate::page::state::PageStateRef;
use crate::webdriver::action_dispatch::window_not_found;
use crate::webdriver::action_objects::ActionsOptions;
use crate::webdriver::bidi;
use crate::webdriver::element_interaction::{clear_an_element, click_an_element, send_keys_to_an_element};
use crate::webdriver::element_location_strategies::{Find, LocationStrategy, StartNode, element_rendered_text, find};
use crate::webdriver::element_references::{get_a_known_element, reference_object};
use crate::webdriver::execute_script::{Script, execute_script, extract_the_script_arguments_from_a_request};
use crate::webdriver::input_commands::{Completion, perform_actions, release_actions};
use crate::webdriver::json::{
    ErrorCode, Json, JsonBuilder, JsonNode, JsonObject, ScriptArguments, Session, WebDriverError,
};
use crate::webdriver::properties::{get_property, object_of};

unsafe extern "C" {
    /// Handles any user prompts of the page of the browsing context, and then runs the steps given the cell, or the
    /// completion steps with the error of doing so.
    /// https://w3c.github.io/webdriver/#dfn-handle-any-user-prompts
    fn web_webdriver_handle_any_user_prompts(
        browsing_context: *mut c_void,
        on_complete: *mut c_void,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );
}

/// A command as C++ hands it over, WebDriver::CommandInput in Libraries/LibWeb/WebDriver/Commands.cpp.
#[repr(C)]
pub struct CommandInput<'a> {
    name: Span<'a, u8>,
    parameters: Span<'a, JsonNode<'a>>,
    /// The URL variable that names an element or a shadow root, and the one that names what is asked of it.
    reference: Span<'a, u8>,
    property_name: Span<'a, u8>,
    /// The timeouts of the session in milliseconds, each of which is null where the command waits forever.
    implicit_wait_timeout: Option<&'a u64>,
    script_timeout: Option<&'a u64>,
    strict_file_interactability: bool,
}

/// What a command does once any user prompts are handled.
enum Endpoint {
    ConsumeUserActivation,
    ExecuteScript(Rc<Script>),
    Find(Rc<Find>),
    GetActiveElement,
    GetCurrentUrl,
    GetPageSource,
    GetTitle,
    PerformActions(Json),
    ReleaseActions,
    /// A command that starts by getting the known element that the reference names.
    OfElement(Vec<u8>, ElementEndpoint),
}

enum ElementEndpoint {
    Clear,
    Click,
    GetAttribute(Vec<u8>),
    GetComputedLabel,
    GetComputedRole,
    GetCssValue(Vec<u8>),
    GetProperty(Vec<u8>),
    GetRect,
    GetShadowRoot,
    GetTagName,
    GetText,
    IsEnabled,
    IsSelected,
    SendKeys {
        text: Vec<u8>,
        strict_file_interactability: bool,
    },
}

/// A command that runs.
#[derive(Clone, Trace)]
pub(super) struct Command {
    pub(super) page: PageStateRef,
    pub(super) browsing_context: CppBrowsingContext,
    /// The completion steps of the command, a GC::Function<void(WebDriver::Response)>.
    pub(super) on_complete: CppCell,
    /// The steps that select files for an input element, a WebDriver::SelectFiles.
    pub(super) select_files: CppCell,
}

/// A command that runs once any user prompts are handled.
#[derive(Clone, Trace)]
struct PendingCommand {
    command: Command,
    #[gc(untraced = "it holds no GC cells")]
    endpoint: Rc<Endpoint>,
    /// The arguments of the script that the command executes, if it does.
    script_arguments: Option<Gc<EmbedderCell<ScriptArguments>>>,
}

/// Runs the completion steps of a command, a GC::Function<void(WebDriver::Response)>, with the result of the steps, which
/// append the data to the builder.
pub(super) fn complete_command(on_complete: &CppCell, steps: impl FnOnce(&JsonBuilder) -> Result<(), WebDriverError>) {
    let mut steps = Some(steps);
    bidi::complete_command(on_complete.as_ptr(), |builder, error| {
        let steps = steps.take().expect("the completion steps take the result once");
        steps(builder).inspect_err(|failure| failure.set_in(error)).is_ok()
    });
}

/// The data of a command that succeeded, or none if the command completes later.
pub(super) type CommandResult = Result<Option<Json>, WebDriverError>;

pub(super) fn string(string: &Utf16String) -> Json {
    Json::String(Utf16View::of_string(string).to_wtf8())
}

fn optional_string(string: Option<&Utf16String>) -> Json {
    string.map_or(Json::Null, self::string)
}

/// https://w3c.github.io/webdriver/#dfn-no-longer-open
pub(super) fn active_document(browsing_context: &CppBrowsingContext) -> Result<CppDocument, WebDriverError> {
    // A browsing context is said to be no longer open if its navigable has been destroyed.
    let document = browsing_context.active_document();
    document
        .filter(|_| !browsing_context.is_no_longer_open())
        .ok_or_else(window_not_found)
}

/// The active document of the current top-level browsing context, if this process hosts it.
/// https://w3c.github.io/webdriver/#dfn-current-top-level-browsing-context
fn top_level_document(browsing_context: &CppBrowsingContext) -> Result<CppDocument, WebDriverError> {
    let mut document = active_document(browsing_context)?;
    loop {
        let navigable = document.navigable();
        if navigable
            .as_ref()
            .is_some_and(|navigable| navigable.is_top_level_traversable())
        {
            return Ok(document);
        }
        let container_document = navigable.and_then(|navigable| navigable.container_document());
        document = container_document.ok_or_else(window_not_found)?;
    }
}

impl Endpoint {
    /// The endpoint of the command, whose parameters are valid as far as they are checked before user prompts are
    /// handled.
    fn new(
        vm: &Vm,
        browsing_context: &CppBrowsingContext,
        input: &CommandInput<'_>,
        script_arguments: &mut Option<Gc<EmbedderCell<ScriptArguments>>>,
    ) -> Result<Self, WebDriverError> {
        let parameters = Json::of_nodes(&mut input.parameters.as_slice().iter());
        let reference = || input.reference.as_slice().to_vec();
        let property_name = || input.property_name.as_slice().to_vec();
        let of_element = |endpoint| Ok(Self::OfElement(reference(), endpoint));
        let find = |start_node, finds_one| {
            // 1. Let location strategy be the result of getting a property named "using" from parameters.
            let location_strategy = get_property::<&[u8]>(object_of(&parameters)?, "using")?;

            // 2. If location strategy is not present as a keyword in the table of location strategies, return error
            //    with error code invalid argument.
            let strategy = LocationStrategy::from_keyword(location_strategy).ok_or_else(|| {
                let location_strategy = String::from_utf8_lossy(location_strategy);
                let message = format!("Location strategy '{location_strategy}' is invalid");
                WebDriverError::new(ErrorCode::InvalidArgument, message)
            })?;

            // 3. Let selector be the result of getting a property named "value" from parameters.
            // 4. If selector is undefined, return error with error code invalid argument.
            let selector = get_property::<&[u8]>(object_of(&parameters)?, "value")?.to_vec();

            Ok(Self::Find(Rc::new(Find {
                strategy,
                selector,
                start_node,
                finds_one,
                timeout: input.implicit_wait_timeout.copied(),
            })))
        };
        let mut execute_script = |asynchronous| {
            // 1. Let body and arguments be the result of trying to extract the script arguments from a request with
            //    argument parameters.
            let (body, arguments) = extract_the_script_arguments_from_a_request(vm, browsing_context, &parameters)?;
            *script_arguments = Some(arguments);
            Ok(Self::ExecuteScript(Rc::new(Script {
                body,
                asynchronous,
                timeout: input.script_timeout.copied(),
            })))
        };

        match input.name.as_slice() {
            // https://html.spec.whatwg.org/multipage/interaction.html#user-activation-user-agent-automation
            b"consume_user_activation" => Ok(Self::ConsumeUserActivation),
            // https://w3c.github.io/webdriver/#dfn-find-element
            b"find_element" => find(StartNode::Document, true),
            // https://w3c.github.io/webdriver/#dfn-find-elements
            b"find_elements" => find(StartNode::Document, false),
            // https://w3c.github.io/webdriver/#dfn-find-element-from-element
            b"find_element_from_element" => find(StartNode::Element(reference()), true),
            // https://w3c.github.io/webdriver/#dfn-find-elements-from-element
            b"find_elements_from_element" => find(StartNode::Element(reference()), false),
            // https://w3c.github.io/webdriver/#find-element-from-shadow-root
            b"find_element_from_shadow_root" => find(StartNode::ShadowRoot(reference()), true),
            // https://w3c.github.io/webdriver/#find-elements-from-shadow-root
            b"find_elements_from_shadow_root" => find(StartNode::ShadowRoot(reference()), false),
            // https://w3c.github.io/webdriver/#get-active-element
            b"get_active_element" => Ok(Self::GetActiveElement),
            // https://w3c.github.io/webdriver/#get-current-url
            b"get_current_url" => Ok(Self::GetCurrentUrl),
            // https://w3c.github.io/webdriver/#dfn-get-title
            b"get_title" => Ok(Self::GetTitle),
            // https://w3c.github.io/webdriver/#get-element-shadow-root
            b"get_element_shadow_root" => of_element(ElementEndpoint::GetShadowRoot),
            // https://w3c.github.io/webdriver/#dfn-is-element-selected
            b"is_element_selected" => of_element(ElementEndpoint::IsSelected),
            // https://w3c.github.io/webdriver/#dfn-get-element-attribute
            b"get_element_attribute" => of_element(ElementEndpoint::GetAttribute(property_name())),
            // https://w3c.github.io/webdriver/#dfn-get-element-property
            b"get_element_property" => of_element(ElementEndpoint::GetProperty(property_name())),
            // https://w3c.github.io/webdriver/#dfn-get-element-css-value
            b"get_element_css_value" => of_element(ElementEndpoint::GetCssValue(property_name())),
            // https://w3c.github.io/webdriver/#dfn-get-element-text
            b"get_element_text" => of_element(ElementEndpoint::GetText),
            // https://w3c.github.io/webdriver/#dfn-get-element-tag-name
            b"get_element_tag_name" => of_element(ElementEndpoint::GetTagName),
            // https://w3c.github.io/webdriver/#dfn-get-element-rect
            b"get_element_rect" => of_element(ElementEndpoint::GetRect),
            // https://w3c.github.io/webdriver/#dfn-is-element-enabled
            b"is_element_enabled" => of_element(ElementEndpoint::IsEnabled),
            // https://w3c.github.io/webdriver/#dfn-get-computed-role
            b"get_computed_role" => of_element(ElementEndpoint::GetComputedRole),
            // https://w3c.github.io/webdriver/#get-computed-label
            b"get_computed_label" => of_element(ElementEndpoint::GetComputedLabel),
            // https://w3c.github.io/webdriver/#element-click
            b"element_click" => of_element(ElementEndpoint::Click),
            // https://w3c.github.io/webdriver/#dfn-element-clear
            b"element_clear" => of_element(ElementEndpoint::Clear),
            // https://w3c.github.io/webdriver/#dfn-element-send-keys
            b"element_send_keys" => {
                // 1. Let text be the result of getting a property named "text" from parameters.
                // 2. If text is not a String, return an error with error code invalid argument.
                of_element(ElementEndpoint::SendKeys {
                    text: get_property::<&[u8]>(object_of(&parameters)?, "text")?.to_vec(),
                    strict_file_interactability: input.strict_file_interactability,
                })
            }
            // https://w3c.github.io/webdriver/#dfn-get-page-source
            b"get_source" => Ok(Self::GetPageSource),
            // https://w3c.github.io/webdriver/#dfn-execute-script
            b"execute_script" => execute_script(false),
            // https://w3c.github.io/webdriver/#dfn-execute-async-script
            b"execute_async_script" => execute_script(true),
            // https://w3c.github.io/webdriver/#perform-actions
            b"perform_actions" => Ok(Self::PerformActions(parameters)),
            // https://w3c.github.io/webdriver/#release-actions
            b"release_actions" => Ok(Self::ReleaseActions),
            _ => Err(WebDriverError::new(
                ErrorCode::UnknownCommand,
                "Unknown WebDriver command",
            )),
        }
    }
}

impl Command {
    /// Runs the completion steps of the command.
    pub(super) fn complete(&self, result: Result<Json, WebDriverError>) {
        self.complete_with(|builder| {
            result?.append_to(builder);
            Ok(())
        });
    }

    /// Runs the completion steps of the command with the result of the steps, which append the data to the builder.
    pub(super) fn complete_with(&self, steps: impl FnOnce(&JsonBuilder) -> Result<(), WebDriverError>) {
        complete_command(&self.on_complete, steps);
    }
}

impl PendingCommand {
    fn run(vm: &Vm, pending: Self) {
        match pending.perform(vm) {
            Ok(Some(data)) => pending.command.complete(Ok(data)),
            Ok(None) => {}
            Err(error) => pending.command.complete(Err(error)),
        }
    }

    /// The steps of the command that follow those that handle any user prompts.
    fn perform(&self, vm: &Vm) -> CommandResult {
        let command = &self.command;
        let cx = on_main_thread(vm);
        let document = active_document(&command.browsing_context)?;
        match &*self.endpoint {
            Endpoint::ConsumeUserActivation => {
                // 1. Let window be the current browsing context's active window.
                // 2. Let consume be true if window has transient activation; otherwise false.
                let window = document.window().filter(|window| window.has_transient_activation());

                // 3. If consume is true, then consume user activation of window.
                if let Some(window) = &window {
                    window.consume_user_activation();
                }

                // 4. Return success with data consume.
                Ok(Some(Json::Boolean(window.is_some())))
            }
            Endpoint::ExecuteScript(script) => {
                let arguments = self.script_arguments.expect("a script has arguments");
                execute_script(vm, command.clone(), &document, Rc::clone(script), arguments);
                Ok(None)
            }
            Endpoint::Find(find) => {
                self::find(vm, command.clone(), Rc::clone(find));
                Ok(None)
            }
            Endpoint::GetActiveElement => {
                // 3. Let active element be the active element of the current browsing context’s document element.
                let active_element = active_element_of(&document.node());

                // 4. If active element is a non-null element, return success with data set to web element reference
                //    object for active element. Otherwise, return error with error code no such element.
                let active_element = active_element.ok_or_else(|| {
                    let message = "The current document does not have an active element";
                    WebDriverError::new(ErrorCode::NoSuchElement, message)
                })?;
                reference_object(vm, &command.browsing_context, active_element).map(Some)
            }
            Endpoint::GetCurrentUrl => {
                // 3. Let url be the serialization of the current top-level browsing context’s active document’s
                //    document URL.
                let url = top_level_document(&command.browsing_context)?.url();

                // 4. Return success with data url.
                Ok(Some(Json::string(url.serialize(ExcludeFragment::No))))
            }
            Endpoint::GetTitle => {
                // 3. Let title be the initial value of the title IDL attribute of the current top-level browsing
                //    context's active document.
                let document = top_level_document(&command.browsing_context)?;

                // 4. Return success with data title.
                Ok(Some(string(&dom_bindings::document_title(cx, document.cell()))))
            }
            Endpoint::GetPageSource => {
                // 3. Let source be the result of invoking the fragment serializing algorithm on a fictional node whose
                //    only child is the document element providing true for the require well-formed flag. If this causes
                //    an exception to be thrown, let source be null.
                let source = dom_bindings::document_element(cx, document.cell())
                    .and_then(|element| fragment_serializing_algorithm_steps(&element.into(), cx, true, true).ok());

                // 4. Let source be the result of serializing to string session's current browsing context's active
                //    document, if source is null.
                let source = source
                    .or_else(|| fragment_serializing_algorithm_steps(&document.node(), cx, false, false).ok())
                    .expect("serializing without requiring well-formed markup does not throw");

                // 5. Return success with data source.
                Ok(Some(string(&source)))
            }
            Endpoint::PerformActions(parameters) => {
                perform_actions(
                    vm,
                    command.page,
                    command.browsing_context.clone(),
                    parameters,
                    ActionsOptions::WebElementOrigins,
                    Completion::Command(command.on_complete.clone()),
                );
                Ok(None)
            }
            Endpoint::ReleaseActions => {
                release_actions(
                    vm,
                    command.page,
                    command.browsing_context.clone(),
                    ActionsOptions::WebElementOrigins,
                    Completion::Command(command.on_complete.clone()),
                );
                Ok(None)
            }
            Endpoint::OfElement(reference, endpoint) => {
                // 3. Let element be the result of trying to get a known element with session and URL variables[element
                //    id].
                let element = get_a_known_element(vm, &command.browsing_context, reference)?;
                command.perform_on_element(vm, &document, element, reference, endpoint)
            }
        }
    }
}

impl Command {
    /// Runs the steps of a command that follow getting the known element.
    fn perform_on_element(
        &self,
        vm: &Vm,
        document: &CppDocument,
        element: DomNode,
        reference: &[u8],
        endpoint: &ElementEndpoint,
    ) -> CommandResult {
        let cx = on_main_thread(vm);
        let data = match endpoint {
            ElementEndpoint::Clear => {
                clear_an_element(vm, document, element)?;
                Json::Null
            }
            ElementEndpoint::Click => {
                click_an_element(vm, self, document, element)?;
                return Ok(None);
            }
            ElementEndpoint::SendKeys {
                text,
                strict_file_interactability,
            } => return send_keys_to_an_element(vm, self, element, text, *strict_file_interactability),
            ElementEndpoint::GetShadowRoot => {
                // 4. Let shadow root be element's shadow root.
                // 5. If shadow root is null, return error with error code no such shadow root.
                let shadow_root = dom_bindings::shadow_root(cx, element.cell()).ok_or_else(|| {
                    let reference = String::from_utf8_lossy(reference);
                    let message = format!("Element with ID '{reference}' does not have a shadow root");
                    WebDriverError::new(ErrorCode::NoSuchShadowRoot, message)
                })?;

                // 6. Let serialized be the shadow root reference object for session and shadow root.
                // 7. Return success with data serialized.
                reference_object(vm, &self.browsing_context, shadow_root.into())?
            }
            ElementEndpoint::IsSelected => Json::Boolean(webdriver::is_element_selected(cx, element.cell())),
            ElementEndpoint::GetAttribute(name) => {
                // 4. Let name be URL variables["name"].
                // 5. Let result be the result of the first matching condition:
                let utf16_name = utf16_string_of_utf8(Span::new(name));

                if is_boolean_attribute(name) {
                    // -> If name is a boolean attribute
                    //    "true" (string) if the element hasAttribute() with name, otherwise null.
                    if dom_bindings::has_attribute(cx, element.cell(), &utf16_name) {
                        Json::string("true")
                    } else {
                        Json::Null
                    }
                } else {
                    // -> Otherwise
                    //    The result of getting an attribute by name name.
                    // SAFETY: The node is a live element, and this runs on the main thread.
                    optional_string(unsafe { element_get_attribute(element.cell(), &utf16_name) }.as_ref())
                }

                // 6. Return success with data result.
            }
            ElementEndpoint::GetProperty(name) => {
                self.get_element_property(vm, document, element, name);
                return Ok(None);
            }
            ElementEndpoint::GetCssValue(name) => {
                // 4. Let computed value be the result of the first matching condition:
                // -> session's current browsing context's active document's type is not "xml"
                //    computed value of parameter URL variables["property name"] from element's style declarations.
                // -> Otherwise
                //    "" (empty string)
                let property = property_from_name(&utf16_string_of_utf8(Span::new(name)));
                let computed_value = property
                    .filter(|_| !is_in_xml_document(&element))
                    .and_then(|(name, property)| {
                        computed_style_map::serialized_computed_value(cx, element.cell(), property, &name)
                    });

                // 5. Return success with data computed value.
                string(&computed_value.unwrap_or_default())
            }
            ElementEndpoint::GetText => {
                // 4. Let rendered text be the result of performing implementation-specific steps whose result is
                //    exactly the same as the result of a Function.[[Call]](null, element) with bot.dom.getVisibleText
                //    as the this value.
                // 5. Return success with data rendered text.
                Json::String(element_rendered_text(vm, element))
            }
            ElementEndpoint::GetTagName => {
                // 4. Let qualified name be the result of getting element's tagName IDL attribute.
                // FIXME: Spec-issue: The tagName attribute is uppercase, but lowercase is used in other engines.
                //        https://github.com/web-platform-tests/wpt/issues/16830
                let qualified_name = dom_bindings::element_name_part(cx, element.cell(), ElementNamePart::LocalName)
                    .expect("an element has a local name");

                // 5. Return success with data qualified name.
                string(&Utf16String::from(&qualified_name))
            }
            ElementEndpoint::GetRect => absolute_rect_of_element(vm, document, element),
            ElementEndpoint::IsEnabled => {
                // 4. Let enabled be a boolean initially set to true if the current browsing context’s active
                //    document’s type is not "xml".
                // 5. Otherwise, let enabled to false and jump to the last step of this algorithm.
                // 6. Set enabled to false if a form control is disabled.
                let enabled = !is_in_xml_document(&element) && !webdriver::is_disabled_form_control(cx, element.cell());

                // 7. Return success with data enabled.
                Json::Boolean(enabled)
            }
            ElementEndpoint::GetComputedRole => {
                // 4. Let role be the result of computing the WAI-ARIA role of element.
                // 5. Return success with data role.
                dom_bindings::computed_role(cx, element.cell()).map_or(Json::Null, Json::string)
            }
            ElementEndpoint::GetComputedLabel => {
                // 4. Let label be the result of a Accessible Name and Description Computation for the Accessible Name
                //    of the element.
                // 5. Return success with data label.
                string(&dom_bindings::accessible_name(cx, element.cell()))
            }
        };
        Ok(Some(data))
    }

    /// Steps 5 to 7 of https://w3c.github.io/webdriver/#dfn-get-element-property
    fn get_element_property(&self, vm: &Vm, document: &CppDocument, element: DomNode, name: &[u8]) {
        let realm = document.relevant_settings_object().realm();
        let name = PropertyKey::from_utf16_string(&utf16_string_of_utf8(Span::new(name)));

        // 5. Let property be the result of calling the Object.[[GetProperty]](name) on element.
        // 6. Let result be the value of property if not undefined, or null.
        // 7. Return success with data result.
        // NB: Getting the property and the JSON clone of its value can run script.
        with_temporary_execution_context(realm, || {
            let property = wrap_node_in_realm(realm, element.cell()).get(vm, &name);
            let property = Root::new(vm, property.unwrap_or(Value::NULL));
            self.complete_with(|builder| {
                Session::new(vm, self.browsing_context.clone()).json_clone(builder, property.value())
            });
        });
    }
}

/// Steps 4 to 7 of https://w3c.github.io/webdriver/#dfn-get-element-rect
fn absolute_rect_of_element(vm: &Vm, document: &CppDocument, element: DomNode) -> Json {
    // 4. Calculate the absolute position of element and let it be coordinates.
    // https://w3c.github.io/webdriver/#dfn-calculate-the-absolute-position
    // 1. Let rect be the value returned by calling getBoundingClientRect().
    let cx = on_main_thread(vm);
    let rect = element_bounding_client_rect(cx, element.cell());

    // 2. Let window be the associated window of current top-level browsing context.
    // AD-HOC: The window of the current browsing context, whose viewport rect is relative to. The top-level browsing
    //         context's window is in another process when the current one is in an isolated frame.
    let (scroll_x, scroll_y) = document.window().map_or((0.0, 0.0), |window| {
        let window = window.state();
        (window.scroll_x(cx), window.scroll_y(cx))
    });

    // 3. Let x be (scrollX of window + rect’s x coordinate).
    // 4. Let y be (scrollY of window + rect’s y coordinate).
    // 5. Return a pair of (x, y).
    // 5. Let rect be element’s bounding rectangle.
    // 6. Let body be a new JSON Object initialized with:
    let mut body = JsonObject::default();
    for (key, value) in [
        // "x"
        //     The first value of coordinates.
        ("x", scroll_x as i32 + rect.x.to_int()),
        // "y"
        //     The second value of coordinates.
        ("y", scroll_y as i32 + rect.y.to_int()),
        // "width"
        //     Value of rect’s width dimension.
        ("width", rect.width.to_int()),
        // "height"
        //     Value of rect’s height dimension.
        ("height", rect.height.to_int()),
    ] {
        body.set(key, Json::Integer(value.into()));
    }

    // 7. Return success with data body.
    Json::Object(body)
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#boolean-attribute
fn is_boolean_attribute(attribute: &[u8]) -> bool {
    // NOTE: For web compatibility, this matches the list of attributes which Chromium considers to be booleans,
    //       excluding attributes that are only used by Chromium itself:
    //       https://source.chromium.org/chromium/chromium/src/+/460b7c003cf89fc9493e721701906f19e5f6a387:chrome/test/chromedriver/element_commands.cc;l=48-94
    const BOOLEAN_ATTRIBUTES: [&str; 40] = [
        "allowfullscreen",
        "async",
        "autofocus",
        "autoplay",
        "checked",
        "compact",
        "controls",
        "declare",
        "default",
        "defaultchecked",
        "defaultselected",
        "defer",
        "disabled",
        "ended",
        "formnovalidate",
        "hidden",
        "indeterminate",
        "iscontenteditable",
        "ismap",
        "itemscope",
        "loop",
        "multiple",
        "muted",
        "nohref",
        "nomodule",
        "noresize",
        "noshade",
        "novalidate",
        "nowrap",
        "open",
        "paused",
        "playsinline",
        "readonly",
        "required",
        "reversed",
        "seeking",
        "selected",
        "switch",
        "truespeed",
        "willvalidate",
    ];
    BOOLEAN_ATTRIBUTES
        .iter()
        .any(|name| attribute.eq_ignore_ascii_case(name.as_bytes()))
}

/// Runs the command, which completes once with the completion steps.
#[unsafe(no_mangle)]
pub extern "C" fn web_webdriver_run_command(
    page: PageStateRef,
    browsing_context: &LentCppCell<cpp_class::BrowsingContext>,
    input: &CommandInput<'_>,
    select_files: &LentCppCell<cpp_class::Cell>,
    on_complete: &LentCppCell<cpp_class::Cell>,
) {
    let vm = Vm::of_this_thread();
    let browsing_context = CppBrowsingContext::from_lent(browsing_context);
    let mut script_arguments = None;
    let endpoint = Endpoint::new(vm, &browsing_context, input, &mut script_arguments);

    // 1. If session's current browsing context is no longer open, return error with error code no such window.
    let endpoint = endpoint.and_then(|endpoint| {
        match endpoint {
            Endpoint::GetCurrentUrl | Endpoint::GetTitle => top_level_document(&browsing_context),
            _ => active_document(&browsing_context),
        }?;
        Ok(endpoint)
    });

    let on_complete = CppCell::from_lent(on_complete);
    let endpoint = match endpoint {
        Ok(endpoint) => endpoint,
        Err(error) => return complete_command(&on_complete, |_| Err(error)),
    };

    let handles_user_prompts = !matches!(endpoint, Endpoint::ConsumeUserActivation);
    let command = Command {
        page,
        browsing_context,
        on_complete,
        select_files: CppCell::from_lent(select_files),
    };
    let cells = (command.browsing_context.as_ptr(), command.on_complete.as_ptr());
    let pending = PendingCommand {
        command,
        endpoint: Rc::new(endpoint),
        script_arguments,
    };
    if !handles_user_prompts {
        return PendingCommand::run(vm, pending);
    }

    // 2. Try to handle any user prompts with session.
    let (browsing_context, on_complete) = cells;
    let steps = pending_steps(vm, pending, PendingCommand::run);
    // SAFETY: The cells are live.
    unsafe { web_webdriver_handle_any_user_prompts(browsing_context, on_complete, steps, run_pending_steps) };
}
