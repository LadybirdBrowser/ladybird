/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLScriptElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/scripting.html#htmlscriptelement

use core::ffi::c_void;
use core::ptr::NonNull;
use libweb_rust::dom::bindings::ScriptHook;

use ak::Utf16String;
use libjs_rust::api::Vm;
use libtextcodec_rust::encoding_for_label;
use liburl_rust::Url;
use libweb_rust::bindings_hooks::ScriptHooks;
use libweb_rust::dom::bindings::{self as dom_bindings, ReflectedAttribute, TokenListAttribute};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::strings::units_equal_ascii;
use libweb_rust::html::script::{InlineScriptPosition, ScriptElementFetchOptions};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::realm_data::running_script_is_of_other_world;
use crate::bindings::world::BrandedCallContext;
use crate::dom::document::{CppDocument, document_of};
use crate::dom::dom_token_list::{DOMTokenList, reflected_token_list};
use crate::fetch::infrastructure::http::requests::ParserMetadata;
use crate::html::cors_setting_attribute::{
    cors_setting_attribute_from_keyword, cors_settings_attribute_credentials_mode,
};
use crate::html::fetching::{
    OnFetchScriptComplete, fetch_a_classic_script, fetch_an_external_module_script_graph,
    fetch_an_inline_module_script_graph, resolve_a_module_integrity_metadata,
};
use crate::html::html_element::get_the_text;
use crate::html::html_link_element::{fetch_priority_state, referrer_policy_state};
use crate::html::import_map::{create_an_import_map_parse_result, register_an_import_map};
use crate::html::running_scripts::{run_a_classic_script, run_a_module_script};
use crate::html::script_fetch_options::ScriptFetchOptions;
use crate::html::scripts::create_a_classic_script;
use crate::trusted_types::trusted_script::TrustedScriptOrDOMString;
use crate::trusted_types::trusted_script_url::TrustedScriptURLOrUSVString;
use crate::trusted_types::trusted_type_policy::{TrustedTypeName, get_trusted_type_compliant_string_for_script};

pub(crate) const HOOKS: ScriptHooks = ScriptHooks {
    running_script_is_of_other_world: || running_script_is_of_other_world(Vm::of_this_thread()),
    create_an_import_map_parse_result,
    register_an_import_map: ScriptHook::new(register_an_import_map),
    fetch_a_classic_script: ScriptHook::new(fetch_a_classic_script_for),
    fetch_an_external_module_script_graph: ScriptHook::new(fetch_an_external_module_script_graph_for),
    fetch_an_inline_module_script_graph: ScriptHook::new(fetch_an_inline_module_script_graph_for),
    create_a_classic_script: create_a_classic_script_for,
    run_a_classic_script: ScriptHook::new(|script| {
        let _ = run_a_classic_script(Vm::of_this_thread(), script, false, None);
    }),
    run_a_module_script: ScriptHook::new(|script| {
        run_a_module_script(Vm::of_this_thread(), script, false);
    }),
};

/// The script fetch options of a script element. Only those of an external module script have no integrity metadata
/// where the element has no integrity attribute, see fetch_an_external_module_script_graph_for().
/// https://html.spec.whatwg.org/multipage/scripting.html#prepare-the-script-element
fn script_fetch_options(options: ScriptElementFetchOptions) -> ScriptFetchOptions {
    let cors_setting = cors_setting_attribute_from_keyword(options.crossorigin.as_ref());
    ScriptFetchOptions {
        cryptographic_nonce: options.cryptographic_nonce,
        integrity_metadata: options.integrity_metadata.unwrap_or_default(),
        parser_metadata: if options.is_parser_inserted {
            ParserMetadata::ParserInserted
        } else {
            ParserMetadata::NotParserInserted
        },
        credentials_mode: cors_settings_attribute_credentials_mode(cors_setting),
        referrer_policy: referrer_policy_state(options.referrer_policy.as_ref()),
        render_blocking: options.is_render_blocking,
        fetch_priority: fetch_priority_state(options.fetch_priority.as_ref()),
    }
}

/// The name that errors in the inline scripts of the document give.
fn filename_of_inline_scripts(document: &CppDocument) -> Utf16String {
    Utf16String::from_utf8(document.shared_url().as_str())
}

fn fetch_a_classic_script_for(
    element: &NodeCell,
    url: &Url,
    options: ScriptElementFetchOptions,
    encoding: &Utf16String,
) {
    let vm = Vm::of_this_thread();
    let cors_setting = cors_setting_attribute_from_keyword(options.crossorigin.as_ref());
    fetch_a_classic_script(
        vm,
        url,
        &document_of(vm, element).relevant_settings_object(),
        script_fetch_options(options),
        cors_setting,
        encoding_for_label(encoding.as_units()).expect("the character encoding is an encoding"),
        OnFetchScriptComplete::MarkAsReady(element.into()),
    );
}

fn fetch_an_external_module_script_graph_for(element: &NodeCell, url: Url, mut options: ScriptElementFetchOptions) {
    let vm = Vm::of_this_thread();
    let settings_object = document_of(vm, element).relevant_settings_object();
    options
        .integrity_metadata
        .get_or_insert_with(|| resolve_a_module_integrity_metadata(vm, &url, settings_object.realm()));

    // AD-HOC: Queue an element task on the networking task source to run the onComplete steps
    // This resolves an edge case where the element can be marked as ready before its steps to run when the result is
    // ready are set.
    // See https://github.com/whatwg/html/issues/12073
    let on_complete = OnFetchScriptComplete::QueueATaskToMarkAsReady(element.into());
    fetch_an_external_module_script_graph(vm, url, &settings_object, script_fetch_options(options), on_complete);
}

fn fetch_an_inline_module_script_graph_for(
    element: &NodeCell,
    source_text: Utf16String,
    position: InlineScriptPosition,
    options: ScriptElementFetchOptions,
) {
    let vm = Vm::of_this_thread();
    let document = document_of(vm, element);
    fetch_an_inline_module_script_graph(
        vm,
        filename_of_inline_scripts(&document),
        source_text,
        &document.base_url(),
        document.relevant_settings_object(),
        script_fetch_options(options),
        position,
        OnFetchScriptComplete::QueueATaskToMarkAsReady(element.into()),
    );
}

fn create_a_classic_script_for(
    element: &NodeCell,
    source_text: Utf16String,
    position: InlineScriptPosition,
    options: ScriptElementFetchOptions,
) -> NonNull<c_void> {
    let vm = Vm::of_this_thread();
    let document = document_of(vm, element);
    create_a_classic_script(
        vm,
        filename_of_inline_scripts(&document),
        source_text,
        &document.relevant_settings_object(),
        document.base_url(),
        script_fetch_options(options),
        false,
        position.source_line_number,
        position.is_in_document_source,
        None,
    )
    .non_null()
}

fn async_attribute() -> ReflectedAttribute {
    const { ReflectedAttribute::new("async") }
}

fn async_name() -> Utf16String {
    Utf16String::from_ascii(b"async")
}

fn src_attribute() -> ReflectedAttribute {
    const { ReflectedAttribute::new("src") }
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-script-async
pub(crate) fn r#async(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // 1. If this's force async is true, then return true.
    // SAFETY: The node is a live HTML script element.
    if unsafe { dom_bindings::script_element_force_async(cx, this.cell()) } {
        return Ok(true);
    }

    // 2. If this's async content attribute is present, then return true.
    // 3. Return false.
    Ok(dom_bindings::has_attribute(cx, this.cell(), &async_name()))
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-script-async
pub(crate) fn set_async(this: &DomNode, cx: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
    // 1. Set this's force async to false.
    // SAFETY: The node is a live HTML script element.
    unsafe { dom_bindings::set_script_element_force_async(cx, this.cell(), false) };

    // 2. If the given value is true, then set this's async content attribute to the empty string.
    // 3. Otherwise, remove this's async content attribute.
    {
        if value {
            dom_bindings::set_reflected_attribute(cx, this.cell(), async_attribute(), Utf16String::default());
        } else {
            dom_bindings::remove_attribute(cx, this.cell(), &async_name());
        }
    }
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-script-text
pub(crate) fn text(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<TrustedScriptOrDOMString> {
    // The text attribute's getter must return this script element's child text content.
    Ok(TrustedScriptOrDOMString::DOMString(dom_bindings::child_text_content(
        cx,
        this.cell(),
    )))
}

/// https://w3c.github.io/trusted-types/dist/spec/#the-text-idl-attribute
pub(crate) fn set_text(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    value: TrustedScriptOrDOMString,
) -> WebIdlResult<()> {
    // 1. Let value be the result of calling Get Trusted Type compliant string with TrustedScript, this’s relevant
    //    global object, the given value, HTMLScriptElement text, and script.
    let value = get_trusted_type_compliant_string_for_script(
        this,
        cx,
        TrustedTypeName::TrustedScript,
        value.into(),
        "HTMLScriptElement text",
    )?;

    // 2. Set this’s script text value to the given value.
    // SAFETY: The node is an HTML script element.
    unsafe { dom_bindings::set_script_element_script_text(cx, this.cell(), &value) };

    // 3. String replace all with the given value within this.
    dom_bindings::string_replace_all(cx, this.cell(), &value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-script-src
pub(crate) fn src(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<TrustedScriptURLOrUSVString> {
    // 1. Let attribute be the result of getting an attribute by namespace and local name given null, src's local name,
    //    and this.
    let attribute_value = dom_bindings::get_attribute_ns(cx, this.cell(), None, &Utf16String::from_ascii(b"src"));

    // 2. If attribute is null, then return the empty string.
    let Some(attribute_value) = attribute_value else {
        return Ok(TrustedScriptURLOrUSVString::USVString(UsvString::from_ascii(b"")));
    };

    // 3. Let urlString be the result of encoding-parsing-and-serializing a URL given attribute's value, relative to
    //    this's node document.
    let url_string = dom_bindings::encoding_parse_and_serialize_url(cx, this.cell(), attribute_value.as_units());

    // 4. If urlString is not failure, then return urlString.
    if let Some(url_string) = url_string {
        return Ok(TrustedScriptURLOrUSVString::USVString(UsvString::from_ascii_string(
            url_string,
        )));
    }

    // 5. Return attribute's value, converted to a scalar value string.
    Ok(TrustedScriptURLOrUSVString::USVString(UsvString::from_utf16_string(
        &attribute_value,
    )))
}

/// https://w3c.github.io/trusted-types/dist/spec/#the-src-idl-attribute
pub(crate) fn set_src(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    value: TrustedScriptURLOrUSVString,
) -> WebIdlResult<()> {
    // 1. Let value be the result of calling Get Trusted Type compliant string with TrustedScriptURL, this’s relevant
    //    global object, the given value, HTMLScriptElement src, and script.
    let value = get_trusted_type_compliant_string_for_script(
        this,
        cx,
        TrustedTypeName::TrustedScriptURL,
        value.into(),
        "HTMLScriptElement src",
    )?;

    // 2. Set this’s src content attribute to value.
    dom_bindings::set_reflected_attribute(cx, this.cell(), src_attribute(), value);
    Ok(())
}

/// https://w3c.github.io/trusted-types/dist/spec/#the-textContent-idl-attribute
pub(crate) fn text_content(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
) -> WebIdlResult<Option<TrustedScriptOrDOMString>> {
    // 1. Return the result of running get text content with this.
    Ok(dom_bindings::text_content(cx, this.cell()).map(TrustedScriptOrDOMString::DOMString))
}

/// https://w3c.github.io/trusted-types/dist/spec/#the-textContent-idl-attribute
pub(crate) fn set_text_content(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    value: Option<TrustedScriptOrDOMString>,
) -> WebIdlResult<()> {
    // NB: The textContent setter of Node acts as if a null value were the empty string,
    //     https://dom.spec.whatwg.org/#dom-node-textcontent, which this one does too.
    let value = value.unwrap_or_else(|| TrustedScriptOrDOMString::DOMString(Utf16String::default()));

    // 1. Let value be the result of calling Get Trusted Type compliant string with TrustedScript, this's relevant
    //    global object, the given value, HTMLScriptElement textContent, and script.
    let value = get_trusted_type_compliant_string_for_script(
        this,
        cx,
        TrustedTypeName::TrustedScript,
        value.into(),
        "HTMLScriptElement textContent",
    )?;

    // 2. Set this’s script text value to value.
    // SAFETY: The node is an HTML script element.
    unsafe { dom_bindings::set_script_element_script_text(cx, this.cell(), &value) };

    // 3. Run set text content with this and value.
    // NB: Setting the text content of an element is to string replace all with value within it.
    dom_bindings::string_replace_all(cx, this.cell(), &value);
    Ok(())
}

/// https://w3c.github.io/trusted-types/dist/spec/#the-innerText-idl-attribute
pub(crate) fn inner_text(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<TrustedScriptOrDOMString> {
    // 1. Return the result of running get text content with this.
    // NB: As for HTMLElement, these are the get the text steps.
    Ok(TrustedScriptOrDOMString::DOMString(get_the_text(this)?))
}

/// https://w3c.github.io/trusted-types/dist/spec/#the-innerText-idl-attribute
pub(crate) fn set_inner_text(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    value: TrustedScriptOrDOMString,
) -> WebIdlResult<()> {
    // 1. Let value be the result of calling Get Trusted Type compliant string with TrustedScript, this’s relevant
    //    global object, the given value, HTMLScriptElement innerText, and script.
    let value = get_trusted_type_compliant_string_for_script(
        this,
        cx,
        TrustedTypeName::TrustedScript,
        value.into(),
        "HTMLScriptElement innerText",
    )?;

    // 2. Set this’s script text value to value.
    // SAFETY: The node is an HTML script element.
    unsafe { dom_bindings::set_script_element_script_text(cx, this.cell(), &value) };

    // 3. Run set the inner text steps with this and value.
    dom_bindings::html_element_set_inner_text(cx, this.cell(), &value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-script-blocking
pub(crate) fn blocking(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMTokenList>> {
    reflected_token_list(this, cx, TokenListAttribute::Blocking)
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-script-supports
pub(crate) fn supports(_: &BrandedCallContext<'_>, r#type: Utf16String) -> WebIdlResult<bool> {
    let r#type = r#type.as_units();
    // 1. If type is "classic", then return true.
    // 2. If type is "module", then return true.
    // 3. If type is "importmap", then return true.
    // FIXME: 4. If type is "speculationrules", then return true.
    // 5. Return false.
    Ok(["classic", "module", "importmap"]
        .iter()
        .any(|supported| units_equal_ascii(r#type, supported)))
}
