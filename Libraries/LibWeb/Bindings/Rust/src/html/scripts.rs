/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The JavaScript side of HTML's scripts, https://html.spec.whatwg.org/multipage/webappapis.html#concept-script.
//!
//! LibWeb's C++ HTML::Script, and its HTML::ClassicScript and HTML::ModuleScript subclasses, keep what C++ uses as
//! typed data: the settings object, the base URL, the filename, the fetch options and the muted errors. Everything a
//! script holds of JavaScript lives here instead, in a ScriptJavaScriptState cell that Rust allocates, reads and
//! traces, and that the C++ script only holds as an opaque cell: the script's record, its parse error and the
//! position of that error, and its error to rethrow.
//!
//! The steps of creating a script that touch JavaScript run here too: parsing classic scripts and JavaScript modules,
//! or turning programs that C++ parsed or compiled off the main thread into records, creating the SyntaxError of a
//! parse error, and creating the synthetic modules of JSON, CSS and text module scripts and the records of WebAssembly
//! module scripts. C++ creates a module script, then hands it over to the steps here, which give it its state. Running
//! scripts (running_scripts.rs), loading their imports (module_loading.rs) and reporting their errors
//! (exception_reporting.rs) read the state directly, and C++ callers that need a script's error to rethrow ask for a
//! typed operation, such as rejecting a promise with it.
//!
//! Fetched scripts are compiled by a ScriptCompilation (script_compilation.rs), which C++ hands over to the steps here.
//!
//! The source code of a script's record is registered with the script registry of its responsible document
//! (script_registry.rs), which DevTools reads it from.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, ErrorKind, ForeignCellSlot, Gc, Module, Object, ParserError, Realm,
    Script, ScriptOrModule, SourceCode, SourceTextModule, Trace, Utf16View, Value, Vm, create_text_module,
    parse_json_module,
};
use liburl_rust::{BasicParseOptions, RustUrl, Url, basic_parse};

use crate::bindings::conversions::ToJs;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{Ref, cell_from_abi, with_temporary_execution_context};
use crate::bindings::lent_string::LentUtf16String;
use crate::bindings::promise::{promise_from_abi, reject_promise};
use crate::bindings::world::with_call_context;
use crate::css::css_style_sheet::CSSStyleSheet;
use crate::html::environments::is_scripting_disabled;
use crate::html::script_compilation::{ScriptCompilation, take_compilation_from_abi};
use crate::html::script_registry::{ScriptSources, register_javascript_source as register_javascript_source_with};

unsafe extern "C" {
    /// A new HTML::ClassicScript with the settings object, the base URL, the filename, which the caller lends, and the
    /// muted errors.
    fn web_html_allocate_a_classic_script(
        settings_object: *mut c_void,
        base_url: *const RustUrl,
        filename: usize,
        muted_errors: bool,
    ) -> *mut c_void;

    /// The ScriptJavaScriptState cell that the HTML::Script holds, or null if it has none yet.
    fn web_html_script_javascript_state(script: *mut c_void) -> *mut c_void;

    /// Gives the HTML::Script the ScriptJavaScriptState cell, which it keeps alive from then on.
    fn web_html_script_set_javascript_state(script: *mut c_void, state: *mut c_void);

    /// The slot of the sources of the script registry of the HTML::Script's responsible document, or null if it has
    /// none.
    fn web_html_script_sources_of_script(script: *mut c_void) -> *mut *mut c_void;

    /// Describes the script that the source code of the HTML::Script's record is registered under with the script
    /// registry of its responsible document, for DevTools.
    fn web_html_did_register_javascript_source(
        script: *mut c_void,
        script_id: u64,
        is_inline_source: bool,
        source_line_number: usize,
        source_length: usize,
    );

    /// Steps 5 and 6 of creating a CSS module script: a new constructed CSSStyleSheet for the responsible document of
    /// the settings object, whose rules are replaced with the source, which the caller lends.
    fn web_html_create_css_module_script_style_sheet(settings_object: *mut c_void, source: usize) -> *mut c_void;
}

/// What an HTML::Script holds of JavaScript.
#[derive(Trace)]
pub(crate) struct ScriptJavaScriptState {
    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-record
    record: Cell<ScriptOrModule>,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-parse-error
    parse_error: Cell<Value>,

    /// The line and column of the parse error, if it is a syntax error of the script's source.
    /// NB: A parse error is created before the script runs, so it has no source location of its own.
    parse_error_position: Cell<Option<(u32, u32)>>,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-error-to-rethrow
    error_to_rethrow: Cell<Value>,

    /// The realm of the wrapper world other than the main one that a classic script is of, whose settings object is
    /// that of the script, if any. Its record is in that realm, and it reports its errors to the global object of that
    /// realm.
    world_realm: Cell<Option<Gc<Realm>>>,
}

static SCRIPT_JAVASCRIPT_STATE_CLASS: EmbedderClass<ScriptJavaScriptState> =
    EmbedderClass::new("HTMLScriptJavaScriptState");

impl EmbedderValue for ScriptJavaScriptState {
    const CLASS: &'static EmbedderClass<Self> = &SCRIPT_JAVASCRIPT_STATE_CLASS;
}

impl ScriptJavaScriptState {
    /// The script's record, a Script Record, if it is a classic script that has one.
    pub(crate) fn script_record(&self) -> Option<Gc<Script>> {
        match self.record.get() {
            ScriptOrModule::Script(record) => Some(record),
            _ => None,
        }
    }

    /// The script's record, a Module Record, if it is a module script that has one.
    pub(crate) fn module_record(&self) -> Option<Gc<Module>> {
        match self.record.get() {
            ScriptOrModule::Module(record) => Some(record),
            _ => None,
        }
    }

    pub(crate) fn parse_error(&self) -> Value {
        self.parse_error.get()
    }

    pub(crate) fn parse_error_position(&self) -> Option<(u32, u32)> {
        self.parse_error_position.get()
    }

    pub(crate) fn error_to_rethrow(&self) -> Value {
        self.error_to_rethrow.get()
    }

    pub(crate) fn set_error_to_rethrow(&self, error: Value) {
        self.error_to_rethrow.set(error);
    }

    pub(crate) fn world_realm(&self) -> Option<Gc<Realm>> {
        self.world_realm.get()
    }

    /// The realm of the script, given its settings object: the realm of the wrapper world other than the main one that
    /// it is of, if it is of one, or else the realm of its settings object. Its record, the errors of its creation and
    /// of loading what it imports, and the module map of what it imports are of this realm.
    pub(crate) fn realm(&self, settings: &CppEnvironmentSettingsObject) -> Gc<Realm> {
        self.world_realm().unwrap_or_else(|| settings.realm())
    }

    fn set_parse_error(&self, error: Value, position: Option<(u32, u32)>) {
        self.parse_error.set(error);
        self.parse_error_position.set(position);
    }
}

/// The JavaScript state of the live HTML::Script, which every script gets when it is created.
pub(crate) fn javascript_state_of(script: NonNull<c_void>) -> Gc<EmbedderCell<ScriptJavaScriptState>> {
    // SAFETY: The script is live.
    let state = unsafe { web_html_script_javascript_state(script.as_ptr()) };
    let state = NonNull::new(state.cast()).expect("every HTML::Script gets its JavaScript state when it is created");
    // SAFETY: The script holds no other cell as its JavaScript state, and keeps it alive.
    unsafe { Gc::from_non_null(state) }
}

/// Gives the new HTML::Script its JavaScript state, with its record, parse error and error to rethrow set to null. The
/// steps that set them later read the state from the script again, which keeps it alive.
fn create_javascript_state(vm: &Vm, script: NonNull<c_void>) {
    let state = SCRIPT_JAVASCRIPT_STATE_CLASS.allocate(vm, |_| ScriptJavaScriptState {
        record: Cell::new(ScriptOrModule::Empty),
        parse_error: Cell::new(Value::NULL),
        parse_error_position: Cell::new(None),
        error_to_rethrow: Cell::new(Value::NULL),
        world_realm: Cell::new(None),
    });
    // NB: From now on the script keeps the state alive, and its creator keeps the script alive.
    // SAFETY: The script is live, and so is the state.
    unsafe { web_html_script_set_javascript_state(script.as_ptr(), state.as_ptr().cast()) };
}

/// The live realm that C++ passes, if not null.
///
/// # Safety
///
/// `realm` must be null or a live realm of LibWeb.
unsafe fn realm_from_abi(realm: *mut c_void) -> Option<Gc<Realm>> {
    // SAFETY: Guaranteed by the caller.
    NonNull::new(realm).map(|realm| unsafe { Gc::from_non_null(realm.cast()) })
}

fn about_blank() -> Url {
    basic_parse("about:blank", BasicParseOptions::new()).expect("about:blank is a valid URL")
}

/// A slot that holds the script as the [[HostDefined]] of its record.
fn host_defined_slot(script: NonNull<c_void>) -> ForeignCellSlot {
    let slot = ForeignCellSlot::empty();
    // SAFETY: The script is a live cell, which the slot keeps alive from now on.
    unsafe { slot.set(Some(script)) };
    slot
}

/// A new SyntaxError in the realm for the first of the syntax errors, and its position.
fn syntax_error_for(vm: &Vm, realm: Gc<Realm>, parser_errors: &[ParserError]) -> (Value, Option<(u32, u32)>) {
    let parser_error = parser_errors
        .first()
        .expect("a source that fails to parse has a syntax error");
    let syntax_error = ErrorKind::SyntaxError.create(vm, realm, Utf16String::from_utf8(&parser_error.to_string()));
    (
        Value::from_object(syntax_error.upcast::<Object>()),
        Some((parser_error.line, parser_error.column)),
    )
}

/// Registers the source code of the script's record with the script registry of its responsible document, for
/// DevTools.
fn register_javascript_source(
    script: NonNull<c_void>,
    source_code: &std::rc::Rc<SourceCode>,
    is_module: bool,
    is_inline_source: bool,
    source_line_number: usize,
) {
    // SAFETY: The script is live.
    let slot = unsafe { web_html_script_sources_of_script(script.as_ptr()) }.cast::<*mut ScriptSources>();
    if slot.is_null() {
        // FIXME: Register worker sources once DevTools can target workers.
        return;
    }
    // SAFETY: The slot is that of the live registry of the script's responsible document.
    let script_id = unsafe { register_javascript_source_with(slot, source_code, is_module, source_line_number) };
    // SAFETY: The script is live.
    unsafe {
        web_html_did_register_javascript_source(
            script.as_ptr(),
            script_id,
            is_inline_source,
            source_line_number,
            source_code.length_in_code_units(),
        );
    }
}

/// What a C++ caller passes about the HTML::Script that it creates and hands over to the steps here.
struct NewScript {
    script: NonNull<c_void>,
    settings: CppEnvironmentSettingsObject,
    display_filename: Utf16String,
}

impl NewScript {
    /// # Safety
    ///
    /// The script and its settings object must be live.
    unsafe fn new(
        script: NonNull<c_void>,
        settings_object: NonNull<c_void>,
        display_filename: LentUtf16String,
    ) -> Self {
        Self {
            script,
            // SAFETY: The caller passes the live settings object of the script.
            settings: unsafe { CppEnvironmentSettingsObject::from_raw(settings_object.as_ptr()) },
            display_filename: display_filename.to_utf16_string(),
        }
    }

    fn filename(&self) -> String {
        Utf16View::of_string(&self.display_filename).to_utf8()
    }

    /// The realm of the script, which its record and the errors of its creation are of, see
    /// ScriptJavaScriptState::realm().
    fn realm(&self) -> Gc<Realm> {
        javascript_state_of(self.script).realm(&self.settings)
    }
}

/// Steps 10 to 13 of creating a classic script, given the result of ParseScript or of turning a program into a
/// Script Record: sets the script's record, or its parse error and error to rethrow.
fn set_classic_script_record(
    vm: &Vm,
    new_script: &NewScript,
    realm: Gc<Realm>,
    result: Result<Gc<Script>, Vec<ParserError>>,
    is_inline_source: bool,
    source_line_number: usize,
) {
    let state = || javascript_state_of(new_script.script);
    match result {
        // 11. If result is a list of errors:
        Err(parser_errors) => {
            // 1. Set script's parse error and its error to rethrow to result[0].
            let (parse_error, position) = syntax_error_for(vm, realm, &parser_errors);
            state().set_parse_error(parse_error, position);
            state().set_error_to_rethrow(parse_error);

            // 2. Return script.
        }
        // 12. Set script's record to result.
        Ok(record) => {
            state().record.set(ScriptOrModule::Script(record));
            register_javascript_source(
                new_script.script,
                record.source_code(),
                false,
                is_inline_source,
                source_line_number,
            );
        }
    }

    // 13. Return script.
}

/// A script of a `world_realm`, the realm of a wrapper world other than the main one whose settings object is the given
/// one, has its record in that realm, and reports its errors to the global object of that realm.
/// https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-classic-script
#[expect(clippy::too_many_arguments, reason = "the algorithm has these arguments")]
pub(crate) fn create_a_classic_script(
    vm: &Vm,
    filename: Utf16String,
    mut source: Utf16String,
    settings: &CppEnvironmentSettingsObject,
    mut base_url: Url,
    source_line_number: usize,
    muted_errors: bool,
    is_inline_source: bool,
    world_realm: Option<Gc<Realm>>,
) -> CppCell {
    // 1. If mutedErrors is true, then set baseURL to about:blank.
    if muted_errors {
        base_url = about_blank();
    }

    // 2. If scripting is disabled for settings and bypassDisabledScripting is false, then set source to the empty string.
    // NB: bypassDisabledScripting is true for a script of a wrapper world other than the main one.
    let bypass_disabled_scripting = world_realm.is_some();
    if is_scripting_disabled(settings) && !bypass_disabled_scripting {
        source = Utf16String::default();
    }

    // 3. Let script be a new classic script that this algorithm will subsequently initialize.
    // 4. Set script's settings object to settings.
    // 5. Set script's base URL to baseURL.
    // 7. Set script's muted errors to mutedErrors.
    // SAFETY: The settings object is live, and the other arguments outlive the call, which returns a live script.
    let script = unsafe {
        CppCell::from_raw(web_html_allocate_a_classic_script(
            settings.as_ptr(),
            &RustUrl::from_url(&base_url),
            filename.raw_identity(),
            muted_errors,
        ))
    };

    // 6. Set script's fetch options to options.
    // NB: Callers set the script's fetch options once it has been created.

    // 8. Set script's parse error and error to rethrow to null.
    create_javascript_state(vm, script.non_null());
    javascript_state_of(script.non_null()).world_realm.set(world_realm);

    // FIXME: 9. Record classic script creation time given script and sourceURLForWindowScripts.

    let new_script = NewScript {
        script: script.non_null(),
        settings: settings.clone(),
        display_filename: filename,
    };

    // 10. Let result be ParseScript(source, settings's realm, script).
    // NOTE: Passing script as the last parameter here ensures result.[[HostDefined]] will be script.
    let realm = new_script.realm();
    let result = Script::parse_with_host_defined(
        vm,
        &source,
        realm,
        &new_script.filename(),
        new_script.display_filename.clone(),
        host_defined_slot(script.non_null()),
        source_line_number,
    );

    set_classic_script_record(vm, &new_script, realm, result, is_inline_source, source_line_number);
    script
}

/// Creates a classic script, for C++, which gives up the filename and the source.
/// https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-classic-script
///
/// # Safety
///
/// `base_url` must be a valid URL, and `world_realm` null or a live realm of LibWeb.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_create_a_classic_script(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    filename: Utf16String,
    source: Utf16String,
    base_url: &RustUrl,
    source_line_number: usize,
    muted_errors: bool,
    is_inline_source: bool,
    world_realm: *mut c_void,
) -> *mut c_void {
    // SAFETY: The caller lends a valid URL, and passes null or a live realm.
    let (base_url, world_realm) = unsafe { (base_url.to_url(), realm_from_abi(world_realm)) };
    create_a_classic_script(
        settings_object.vm(),
        filename,
        source,
        &CppEnvironmentSettingsObject::from_lent(settings_object),
        base_url,
        source_line_number,
        muted_errors,
        is_inline_source,
        world_realm,
    )
    .as_ptr()
}

/// Steps 10 to 13 of creating a classic script, for C++, as create_a_classic_script() runs them, but with the program
/// of a finished compilation of the source instead of ParseScript. Gives up the compilation.
///
/// # Safety
///
/// The script and its settings object must be live, and the compilation a live, finished compilation of a classic
/// script that the caller gives up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_create_classic_script_record_from_compilation(
    script: NonNull<c_void>,
    settings_object: NonNull<c_void>,
    display_filename: LentUtf16String,
    compilation: *mut ScriptCompilation,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live script and its live settings object, and gives up the compilation.
    let (new_script, (program, source_code)) = unsafe {
        (
            NewScript::new(script, settings_object, display_filename),
            take_compilation_from_abi(compilation).into_program(),
        )
    };
    create_javascript_state(vm, script);
    let result = program.create_script(
        vm,
        new_script.realm(),
        source_code,
        &new_script.filename(),
        host_defined_slot(script),
    );
    set_classic_script_record(vm, &new_script, new_script.realm(), result, false, 1);
}

/// Steps 7 to 10 of creating a JavaScript module script, given the result of ParseModule or of turning a program into
/// a Source Text Module Record: sets the script's record, or its parse error.
fn set_javascript_module_script_record(
    vm: &Vm,
    new_script: &NewScript,
    result: Result<Gc<SourceTextModule>, Vec<ParserError>>,
    is_inline_source: bool,
    source_line_number: usize,
) {
    let state = || javascript_state_of(new_script.script);
    match result {
        // 8. If result is a list of errors, then:
        Err(parser_errors) => {
            ak::dbgln!("JavaScriptModuleScript: Failed to parse: {}", parser_errors[0]);

            // 1. Set script's parse error to result[0].
            let (parse_error, position) = syntax_error_for(vm, new_script.realm(), &parser_errors);
            state().set_parse_error(parse_error, position);

            // 2. Return script.
        }
        // AD-HOC: A module request with an attribute key other than "type" makes the script's parse error a
        //         SyntaxError. HostLoadImportedModule checks this for all of the requests, but the
        //         AllImportAttributesSupported step of InnerModuleLoading rejects an unsupported first request before
        //         HostLoadImportedModule can see it, and without an error to rethrow, so the error would never be
        //         reported. Other engines report it when the module script is created as well.
        Ok(record)
            if let Some(key) = record
                .upcast::<Module>()
                .as_cyclic_module()
                .expect("a Source Text Module Record is a Cyclic Module Record")
                .requested_modules()
                .iter()
                .flat_map(|request| request.attributes.iter())
                .find(|attribute| attribute.key != "type")
                .map(|attribute| attribute.key.clone()) =>
        {
            let mut message: Vec<u16> = "Unsupported import attribute key '".encode_utf16().collect();
            message.extend_from_slice(&key.to_utf16());
            message.extend("'".encode_utf16());
            let error = ErrorKind::SyntaxError.create(vm, new_script.realm(), Utf16String::from_utf16(&message));
            state().set_parse_error(Value::from_object(error.upcast::<Object>()), None);
        }
        // 9. Set script's record to result.
        Ok(record) => {
            state().record.set(ScriptOrModule::Module(record.upcast::<Module>()));
            if let Some(source_code) = record.top_level_source_code() {
                register_javascript_source(
                    new_script.script,
                    &source_code,
                    true,
                    is_inline_source,
                    source_line_number,
                );
            }
        }
    }

    // 10. Return script.
}

/// Steps 7 to 10 of https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-javascript-module-script, for
/// C++, which runs the steps before them for the new HTML::ModuleScript, and which gives up the source.
///
/// # Safety
///
/// The script and its settings object must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_create_javascript_module_script_record(
    script: NonNull<c_void>,
    settings_object: NonNull<c_void>,
    display_filename: LentUtf16String,
    source: Utf16String,
    source_line_number: usize,
    is_inline_source: bool,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live script and its live settings object.
    let new_script = unsafe { NewScript::new(script, settings_object, display_filename) };
    create_javascript_state(vm, script);

    // 7. Let result be ParseModule(source, realm, script).
    let source_code = SourceCode::create(new_script.display_filename.clone(), source);
    let result = SourceTextModule::parse_with_host_defined(
        vm,
        source_code,
        new_script.realm(),
        &new_script.filename(),
        host_defined_slot(script),
        source_line_number,
    );

    set_javascript_module_script_record(vm, &new_script, result, is_inline_source, source_line_number);
}

/// Notes `world_realm` as the realm of the script, a module script, and returns it, or the realm of its settings
/// object if `world_realm` is null.
///
/// # Safety
///
/// `world_realm` must be null or a live realm of LibWeb.
unsafe fn realm_of_new_module_script(new_script: &NewScript, world_realm: *mut c_void) -> Gc<Realm> {
    // SAFETY: The caller passes null or a live realm.
    let world_realm = unsafe { realm_from_abi(world_realm) };
    javascript_state_of(new_script.script).world_realm.set(world_realm);
    new_script.realm()
}

/// Steps 7 to 10 of creating a JavaScript module script, for C++, as web_html_create_javascript_module_script_record()
/// runs them, but with the program of a finished compilation of the source instead of ParseModule. Gives up the
/// compilation. A script of `world_realm`, a realm of a wrapper world other than the main one whose settings object is
/// that of the script, if not null, is of that realm instead of the realm of its settings object, as the scripts of
/// the other module script functions here are.
///
/// # Safety
///
/// The script and its settings object must be live, the compilation a live, finished compilation of a module that the
/// caller gives up, and `world_realm` null or a live realm of LibWeb.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_create_javascript_module_script_record_from_compilation(
    script: NonNull<c_void>,
    settings_object: NonNull<c_void>,
    display_filename: LentUtf16String,
    compilation: *mut ScriptCompilation,
    world_realm: *mut c_void,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live script and its live settings object, and gives up the compilation.
    let (new_script, (program, source_code)) = unsafe {
        (
            NewScript::new(script, settings_object, display_filename),
            take_compilation_from_abi(compilation).into_program(),
        )
    };
    create_javascript_state(vm, script);
    // SAFETY: The caller passes null or a live realm.
    let realm = unsafe { realm_of_new_module_script(&new_script, world_realm) };
    let result = program.create_module(
        vm,
        realm,
        source_code,
        &new_script.filename(),
        host_defined_slot(script),
    );
    set_javascript_module_script_record(vm, &new_script, result, false, 1);
}

/// Steps 5 to 8 of https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-css-module-script, for C++,
/// which runs the steps before them for the new HTML::ModuleScript, and which lends the source.
///
/// # Safety
///
/// The script and its settings object must be live, and `world_realm` null or a live realm of LibWeb.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_create_css_module_script_record(
    script: NonNull<c_void>,
    settings_object: NonNull<c_void>,
    display_filename: LentUtf16String,
    source: LentUtf16String,
    world_realm: *mut c_void,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live script and its live settings object.
    let new_script = unsafe { NewScript::new(script, settings_object, display_filename) };
    create_javascript_state(vm, script);
    // SAFETY: The caller passes null or a live realm.
    let realm = unsafe { realm_of_new_module_script(&new_script, world_realm) };

    // 5. Let sheet be the result of running the steps to create a constructed CSSStyleSheet with an empty dictionary
    //    as the argument.
    // 6. Run the steps to synchronously replace the rules of a CSSStyleSheet on sheet given source.
    //    If this throws an exception, catch it, and set script's parse error to that exception, and return script.
    // SAFETY: The settings object is live, and C++ returns a live CSSStyleSheet, which nothing collects before it is
    //         wrapped below.
    let source = source.to_utf16_string();
    let sheet: Ref<CSSStyleSheet> = unsafe {
        cell_from_abi(web_html_create_css_module_script_style_sheet(
            new_script.settings.as_ptr(),
            source.raw_identity(),
        ))
    };

    // 7. Set script's record to the result of CreateDefaultExportSyntheticModule(sheet).
    let sheet = with_call_context(vm, realm, |cx| sheet.to_js(cx)).expect("wrapping a CSSStyleSheet does not throw");
    let record = libjs_rust::api::SyntheticModule::create_default_export_synthetic_module(
        vm,
        realm,
        sheet,
        new_script.filename(),
    );
    javascript_state_of(script)
        .record
        .set(ScriptOrModule::Module(record.upcast::<Module>()));

    // 8. Return script.
}

/// Steps 5 to 7 of https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-json-module-script, for C++,
/// which runs the steps before them for the new HTML::ModuleScript, and which lends the source.
///
/// # Safety
///
/// The script and its settings object must be live, and `world_realm` null or a live realm of LibWeb.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_create_json_module_script_record(
    script: NonNull<c_void>,
    settings_object: NonNull<c_void>,
    display_filename: LentUtf16String,
    source: LentUtf16String,
    world_realm: *mut c_void,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live script and its live settings object.
    let new_script = unsafe { NewScript::new(script, settings_object, display_filename) };
    create_javascript_state(vm, script);
    // SAFETY: The caller passes null or a live realm.
    let realm = unsafe { realm_of_new_module_script(&new_script, world_realm) };
    let source = source.to_utf16_string();

    // 5. Let result be ParseJSONModule(source).
    //    If this throws an exception, catch it, and set script's parse error to that exception, and return script.
    let result = with_temporary_execution_context(realm, || {
        parse_json_module(vm, realm, Utf16View::of_string(&source), new_script.filename())
    });
    let state = javascript_state_of(script);
    match result {
        Err(exception) => state.set_parse_error(exception.value(), None),

        // 6. Set script's record to result.
        Ok(record) => state.record.set(ScriptOrModule::Module(record.upcast::<Module>())),
    }

    // 7. Return script.
}

/// Steps 5 to 7 of https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-text-module-script, for C++,
/// which runs the steps before them for the new HTML::ModuleScript, and which lends the text.
///
/// # Safety
///
/// The script and its settings object must be live, and `world_realm` null or a live realm of LibWeb.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_create_text_module_script_record(
    script: NonNull<c_void>,
    settings_object: NonNull<c_void>,
    display_filename: LentUtf16String,
    text: LentUtf16String,
    world_realm: *mut c_void,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live script and its live settings object.
    let new_script = unsafe { NewScript::new(script, settings_object, display_filename) };
    create_javascript_state(vm, script);
    // SAFETY: The caller passes null or a live realm.
    let realm = unsafe { realm_of_new_module_script(&new_script, world_realm) };
    let text = text.to_utf16_string();

    // 5. Let result be CreateTextModule(text).
    let result = create_text_module(vm, realm, Utf16View::of_string(&text), new_script.filename());

    // 6. Set script's record to result.
    javascript_state_of(script)
        .record
        .set(ScriptOrModule::Module(result.upcast::<Module>()));

    // 7. Return script.
}

/// Steps 7 to 10 of https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-webassembly-module-script, for
/// C++, which runs the steps before them for the new HTML::ModuleScript, and which lends the body bytes.
///
/// # Safety
///
/// The script and its settings object must be live, `body_bytes` readable for `length` bytes, and `world_realm` null
/// or a live realm of LibWeb.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_create_webassembly_module_script_record(
    script: NonNull<c_void>,
    settings_object: NonNull<c_void>,
    display_filename: LentUtf16String,
    body_bytes: *const u8,
    length: usize,
    world_realm: *mut c_void,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live script and its live settings object, and readable body bytes.
    let (new_script, body_bytes) = unsafe {
        (
            NewScript::new(script, settings_object, display_filename),
            ak::slice_from_raw_parts(body_bytes, length),
        )
    };
    create_javascript_state(vm, script);
    // SAFETY: The caller passes null or a live realm.
    let realm = unsafe { realm_of_new_module_script(&new_script, world_realm) };

    // 7. Let result be the result of parsing a web assembly module given bodyBytes, realm, and script.
    // NOTE: Passing script as the last parameter here ensures result.[[HostDefined]] will be script.
    let result = with_temporary_execution_context(realm, || {
        crate::web_assembly::module_record::parse_a_webassembly_module(
            vm,
            realm,
            body_bytes,
            new_script.filename(),
            host_defined_slot(script),
        )
    });

    let state = javascript_state_of(script);
    match result {
        // 8. If the previous step threw an error error, then:
        Err(error) => {
            // 1. Set script's parse error to error.
            state.set_parse_error(error.value(), None);

            // 2. Return script.
        }
        // 9. Set script's record to result.
        Ok(record) => state.record.set(ScriptOrModule::Module(record.upcast::<Module>())),
    }

    // 10. Return script.
}

/// Whether the live HTML::Script's error to rethrow is not null.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_script_has_error_to_rethrow(script: NonNull<c_void>) -> bool {
    !javascript_state_of(script).error_to_rethrow().is_null()
}

/// Rejects the promise, which C++ lends, with the live HTML::Script's error to rethrow, which is not null.
///
/// # Safety
///
/// The promise must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_reject_promise_with_error_to_rethrow(
    script: NonNull<c_void>,
    promise: *mut c_void,
) {
    let vm = Vm::of_this_thread();
    let error_to_rethrow = javascript_state_of(script).error_to_rethrow();
    assert!(!error_to_rethrow.is_null(), "the script has an error to rethrow");
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    reject_promise(vm, promise, error_to_rethrow);
}

/// The live HTML::Script's error to rethrow, as a string for debug output, which the caller owns.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_script_error_to_rethrow_description(script: NonNull<c_void>) -> Utf16String {
    javascript_state_of(script)
        .error_to_rethrow()
        .to_utf16_string_without_side_effects()
}
