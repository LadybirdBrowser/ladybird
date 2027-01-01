/*
 * Copyright (c) 2021, Ali Mohammad Pur <mpfard@serenityos.org>
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The WebAssembly namespace, https://webassembly.github.io/spec/js-api/#webassembly-namespace, and its streaming
//! functions, https://webassembly.github.io/spec/web-api/index.html#streaming-modules

use core::cell::RefCell;
use libjs_rust::api::ref_cell_for_trace;
use libwebcommon_rust::fetch::mime::extract_mime_type;
use std::sync::Arc;

use libjs_rust::api::{
    Attribute, EmbedderCell, EmbedderClass, EmbedderValue, ErrorKind, FunctionObject, Gc, Object, PropertyAttributes,
    PropertyKey, Realm, ThrowCompletionOr, Trace, Value, Visitor, Vm,
};

use crate::bindings::callback::CallbackFunction;
#[cfg(web_idl_bindings)]
use crate::bindings::conversions::ToJs;
use crate::bindings::conversions::{BufferSource, UsvString};
use crate::bindings::interface::{Ref, allocate, to_interface, with_temporary_execution_context_and_callbacks};
use crate::bindings::promise::{TaskSource, in_parallel, queue_a_task};
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, BrandedCallContext, PromiseSteps, StoredPromise, StoredValue};
use crate::bindings::{Exception, MustNotThrow, WebIdlResult};
use crate::fetch::body::ConsumeBodyType;
use crate::fetch::response::{Response, is_ok_status};
use crate::web_assembly::builtins::validate_builtins_and_imported_strings;
use crate::web_assembly::errors::{WebAssemblyError, error_constructor, throw_webassembly_error};
use crate::web_assembly::exported_function::exported_function_address;
use crate::web_assembly::instance::{Instance, instantiate_the_core_of_a_webassembly_module, read_the_imports};
use crate::web_assembly::module::Module;
use crate::web_assembly::promise_integration::create_promising_function;
use crate::web_assembly::tag::Tag;
use crate::web_assembly::{Agent, CompiledModule, compile_a_webassembly_module, stable_bytes_of};

/// https://webassembly.github.io/spec/js-api/#dictdef-webassemblyinstantiatedsource
pub(crate) struct WebAssemblyInstantiatedSource {
    pub(crate) module: Ref<Module>,
    pub(crate) instance: Ref<Instance>,
}

impl WebAssemblyInstantiatedSource {
    fn into_js(self, cx: &BrandedCallContext<'_>) -> libjs_rust::api::ThrowCompletionOr<Value> {
        // NB: The generated bindings convert the dictionary, which a build of the crate on its own leaves out.
        #[cfg(web_idl_bindings)]
        return ToJs::to_js(self, cx);
        #[cfg(not(web_idl_bindings))]
        {
            let _ = (self, cx);
            unreachable!("only the generated bindings resolve a promise with the dictionary")
        }
    }
}

/// https://webassembly.github.io/spec/js-api/#dictdef-webassemblycompileoptions
#[derive(Clone, Default, Trace)]
pub(crate) struct WebAssemblyCompileOptions {
    #[gc(untraced)]
    pub(crate) imported_string_constants: Option<UsvString>,
    #[gc(untraced)]
    pub(crate) builtins: Vec<UsvString>,
}

static COMPILE_OPTIONS_CLASS: EmbedderClass<WebAssemblyCompileOptions> =
    EmbedderClass::new("WebAssemblyCompileOptions");

impl EmbedderValue for WebAssemblyCompileOptions {
    const CLASS: &'static EmbedderClass<Self> = &COMPILE_OPTIONS_CLASS;
}

pub(crate) struct WebAssembly;

/// The bytes that asynchronously compiling a module compiles in parallel, the options it compiles them with, and what
/// compiling them results in.
struct CompileJob {
    bytes: RefCell<Vec<u8>>,
    options: RefCell<WebAssemblyCompileOptions>,
    result: RefCell<Option<Result<CompiledModule, StoredValue>>>,
}

// SAFETY: The exception that compiling the bytes throws is the one cell the job holds.
unsafe impl Trace for CompileJob {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: Nothing writes the result while a collection traces it.
        if let Some(Err(exception)) = unsafe { ref_cell_for_trace(&self.result) } {
            exception.trace(visitor);
        }
    }
}

static COMPILE_JOB_CLASS: EmbedderClass<CompileJob> = EmbedderClass::new("WebAssemblyCompileJob");

impl EmbedderValue for CompileJob {
    const CLASS: &'static EmbedderClass<Self> = &COMPILE_JOB_CLASS;
}

/// https://webassembly.github.io/spec/js-api/#asynchronously-compile-a-webassembly-module
fn asynchronously_compile_a_webassembly_module(
    vm: &Vm,
    realm: Gc<Realm>,
    bytes: Vec<u8>,
    options: WebAssemblyCompileOptions,
    task_source: TaskSource,
) -> StoredPromise {
    // 1. Let promise be a new Promise.
    let promise = StoredPromise::create(vm, realm);

    // 2. Run the following steps in parallel:
    let job = COMPILE_JOB_CLASS.allocate(vm, |_| CompileJob {
        bytes: RefCell::new(bytes),
        options: RefCell::new(options),
        result: RefCell::new(None),
    });
    in_parallel(
        vm,
        realm,
        (promise, job, task_source),
        |vm, (promise, job, task_source)| {
            // 1. Compile the WebAssembly module bytes and store the result as module.
            let realm = vm.current_realm().expect("the steps run in the realm of the promise");
            let result = compile_a_webassembly_module(vm, realm, job.bytes.take())
                .map_err(|throw| StoredValue::from(throw.value()));
            *job.result.borrow_mut() = Some(result);

            // 2. Queue a task on taskSource, if provided, to perform the following steps:
            queue_a_task(vm, task_source, (promise, job), |vm, (promise, job)| {
                let realm = promise.realm();
                with_temporary_execution_context_and_callbacks(realm, || {
                    // 1. If module is error, reject promise with a CompileError exception and return.
                    let module = match job.result.take().expect("the module is compiled before the task runs") {
                        Ok(module) => module,
                        Err(exception) => {
                            promise.reject(vm, exception);
                            return;
                        }
                    };

                    let options = job.options.take();

                    // 2. Let builtinSetNames be options["builtins"].
                    let builtin_set_names = options.builtins;

                    // 3. Let importedStringModule be options["importedStringConstants"].
                    let imported_string_module = options.imported_string_constants;

                    // 4. If validating builtins and imported strings for module with builtinSetNames and importedStringModule is
                    //    false, reject promise with a CompileError exception.
                    if !validate_builtins_and_imported_strings(
                        vm,
                        &module,
                        &builtin_set_names,
                        imported_string_module.as_ref(),
                    ) {
                        let throw = throw_webassembly_error(
                            vm,
                            realm,
                            WebAssemblyError::Compile,
                            "Invalid builtin or imported string",
                        );
                        promise.reject(vm, throw.value());
                    }
                    // 5. Otherwise,
                    else {
                        // 1. Construct a WebAssembly module object from module, bytes, builtinSetNames, importedStringModule, and
                        //    let moduleObject be the result.
                        let module_object =
                            allocate(vm, |_| Module::new(module, builtin_set_names, imported_string_module));

                        // 2. Resolve promise with moduleObject.
                        promise.resolve(vm, module_object);
                    }
                });
            });
        },
    );

    // 3. Return promise.
    promise
}

/// https://webassembly.github.io/spec/js-api/#asynchronously-instantiate-a-webassembly-module
fn asynchronously_instantiate_a_webassembly_module(
    vm: &Vm,
    realm: Gc<Realm>,
    module_object: Ref<Module>,
    import_object: Option<Gc<Object>>,
) -> StoredPromise {
    // 1. Let promise be a new promise.
    let promise = StoredPromise::create(vm, realm);

    // 2. Let module be moduleObject.[[Module]].
    let module = module_object.compiled_module().clone();

    // 3. Let builtinSetNames be moduleObject.[[BuiltinSets]].
    let builtin_set_names = module_object.builtin_sets();

    // 4. Let importedStringModule be moduleObject.[[ImportedStringModule]].
    let imported_string_module = module_object.imported_string_module();

    // 5. Read the imports of module with imports importObject, builtinSetNames and importedStringModule, and let imports
    //    be the result. If this operation throws an exception, catch it, reject promise with the exception, and return
    //    promise.
    let imports = match read_the_imports(vm, &module, import_object, builtin_set_names, imported_string_module) {
        Ok(imports) => imports,
        Err(throw) => {
            promise.reject(vm, throw.value());
            return promise;
        }
    };

    // 6. Run the following steps in parallel:
    //   1. Queue a task to perform the following steps: Note: Implementation-specific work may be performed here.
    queue_a_task(
        vm,
        TaskSource::Unspecified,
        (promise, module_object, imports),
        |vm, (promise, module_object, imports)| {
            let realm = promise.realm();
            with_temporary_execution_context_and_callbacks(realm, || {
                let module = module_object.compiled_module().clone();

                // 1. Instantiate the core of a WebAssembly module module with imports, and let instance be the result.
                //    If this throws an exception, catch it, reject promise with the exception, and terminate these substeps.
                let instance = match instantiate_the_core_of_a_webassembly_module(vm, &module, &imports) {
                    Ok(instance) => instance,
                    Err(throw) => {
                        promise.reject(vm, throw.value());
                        return;
                    }
                };

                // 2. Let instanceObject be a new Instance.
                // 3. Initialize instanceObject from module and instance. If this throws an exception, catch it, reject promise with the exception, and terminate these substeps.
                let instance_object = allocate(vm, |_| Instance::initialize(vm, realm, instance));

                // 4. Resolve promise with instanceObject.
                promise.resolve(vm, instance_object);
            });
        },
    );

    // 7. Return promise.
    promise
}

/// https://webassembly.github.io/spec/js-api/#instantiate-a-promise-of-a-module
fn instantiate_a_promise_of_a_module(
    vm: &Vm,
    realm: Gc<Realm>,
    promise_of_module: StoredPromise,
    import_object: Option<Gc<Object>>,
) -> StoredPromise {
    // 1. Let promise be a new Promise.
    let promise = StoredPromise::create(vm, realm);

    // FIXME: Spec should use react to promise here instead of separate upon fulfillment and upon rejection steps

    promise_of_module.react(
        vm,
        ModulePromiseSettled {
            promise,
            import_object: import_object.map(|object| Value::from_object(object).into()),
        },
    );

    // 4. Return promise.
    promise
}

/// Steps 2.1 to 2.8 of compiling a potential WebAssembly response: the checks of the Response object, then consuming
/// its body as an ArrayBuffer, whose promise it returns. Throws the TypeError of a check that fails.
/// https://webassembly.github.io/spec/web-api/index.html#compile-a-potential-webassembly-response
fn consume_webassembly_response(
    vm: &Vm,
    return_value: StoredPromise,
    unwrapped_source: Value,
) -> ThrowCompletionOr<StoredPromise> {
    // 1. Let response be unwrappedSource’s response.
    let response_object = to_interface::<Response>(vm, unwrapped_source)?;
    let response = response_object.record();

    // 2. Let mimeType be the result of getting `Content-Type` from response’s header list.
    // 3. If mimeType is null, reject returnValue with a TypeError and abort these substeps.
    // 4. Remove all HTTP tab or space byte from the start and end of mimeType.
    // 5. If mimeType is not a byte-case-insensitive match for `application/wasm`, reject returnValue with a TypeError
    //    and abort these substeps.
    // Note: extra parameters are not allowed, including the empty `application/wasm;`.
    // FIXME: Validate these extra constraints that are not checked by extract_mime_type()
    let is_wasm = extract_mime_type(&*response.header_list.borrow()).is_some_and(|mime_type| {
        let essence = mime_type.essence();
        essence.type_ == "application" && essence.subtype == "wasm"
    });
    if !is_wasm {
        return type_error(vm, "Response does not match the application/wasm MIME type");
    }

    // 6. If response is not CORS-same-origin, reject returnValue with a TypeError and abort these substeps.
    if !response.is_cors_same_origin() {
        return type_error(vm, "Response is not CORS-same-origin");
    }

    // 7. If response’s status is not an ok status, reject returnValue with a TypeError and abort these substeps.
    if !is_ok_status(response.status) {
        return type_error(vm, "Response does not represent an ok status");
    }

    // 8. Consume response’s body as an ArrayBuffer, and let bodyPromise be the result.
    let body_promise = StoredPromise::create(vm, return_value.realm());
    response_object
        .consume_body(vm, body_promise, ConsumeBodyType::ArrayBuffer)
        .must();
    Ok(body_promise)
}

fn type_error<T>(vm: &Vm, message: &str) -> ThrowCompletionOr<T> {
    vm.throw_completion_with_utf16_message(ErrorKind::TypeError, ak::Utf16String::from_utf8(message))
}

/// https://webassembly.github.io/spec/web-api/index.html#compile-a-potential-webassembly-response
fn compile_a_potential_webassembly_response(
    vm: &Vm,
    realm: Gc<Realm>,
    source: StoredPromise,
    options: WebAssemblyCompileOptions,
) -> StoredPromise {
    // Note: This algorithm accepts a Response object, or a promise for one, and compiles and instantiates the resulting bytes of the response.
    //       This compilation can be performed in the background and in a streaming manner.
    //       If the Response is not CORS-same-origin, does not represent an ok status, or does not match the `application/wasm` MIME type,
    //       the returned promise will be rejected with a TypeError; if compilation or instantiation fails,
    //       the returned promise will be rejected with a CompileError or other relevant error type, depending on the cause of failure.

    // 1. Let returnValue be a new promise
    let return_value = StoredPromise::create(vm, realm);

    // NB: The reactions hold the options in a cell of their own, as what they capture is traced.
    let options = COMPILE_OPTIONS_CLASS.allocate(vm, |_| options);

    source.react(vm, ResponseSourceSettled { return_value, options });

    // 4. Return returnValue.
    return_value
}

impl WebAssembly {
    // https://webassembly.github.io/spec/js-api/#error-objects
    // https://webassembly.github.io/js-promise-integration/js-api/#error-objects
    pub(crate) fn initialize(cx: &BrandedCallContext<'_>, namespace_object: Gc<Object>) {
        let vm = cx.vm();

        // 1. Let namespaceObject be the namespace object.
        // 2. For each error of « "CompileError", "LinkError", "RuntimeError", "SuspendError" »,
        // 2.1. Let constructor be a new object, implementing the NativeError Object Structure, with NativeError set to error.
        // 2.2. ! DefineMethodProperty(namespaceObject, error, constructor, false).
        let attributes = PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE);
        for error in WebAssemblyError::ALL {
            let constructor = error_constructor(vm, cx.realm(), error);
            namespace_object.define_direct_property(
                vm,
                &PropertyKey::from_utf8(error.name()),
                Value::from_object(constructor),
                attributes,
            );
        }
    }

    // https://webassembly.github.io/spec/js-api/#dom-webassembly-jstag
    pub(crate) fn js_tag(cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Tag>> {
        // 1. Let JSTagAddr be the result of getting the JavaScript exception tag.
        // 2. Let JSTagObject be the result of creating a Tag object from JSTagAddr.
        // 3. Return JSTagObject.
        let tag = Agent::the(cx.vm()).js_tag();
        Ok(Tag::from_address(cx.vm(), cx.realm(), tag))
    }

    // https://webassembly.github.io/js-promise-integration/js-api/#dom-webassembly-promising
    pub(crate) fn promising(
        cx: &BrandedCallContext<'_>,
        wasm_func: CallbackFunction,
    ) -> WebIdlResult<Gc<FunctionObject>> {
        // 1. If IsCallable(wasmFunc) is false, throw a TypeError.
        // NB: Converting the argument to a Function has thrown it.
        // 2. If wasmFunc does not have a [[FunctionAddress]] internal slot, throw a TypeError.
        let Some(function) = exported_function_address(wasm_func.callback_object()) else {
            return Err(Exception::type_error(
                "The function is not a WebAssembly exported function",
            ));
        };

        Ok(create_promising_function(cx.vm(), function).upcast())
    }

    // https://webassembly.github.io/spec/js-api/#dom-webassembly-validate
    pub(crate) fn validate(
        cx: &BrandedCallContext<'_>,
        bytes: BufferSource,
        options: WebAssemblyCompileOptions,
    ) -> WebIdlResult<bool> {
        // 1. Let stableBytes be a copy of the bytes held by the buffer bytes.
        let stable_bytes = stable_bytes_of(bytes);

        // 2. Compile stableBytes as a WebAssembly module and store the results as module.
        let module = libwasm_engine::compile_owned(stable_bytes.into_boxed_slice());

        // 3. If module is error, return false.
        let Ok(module) = module else {
            return Ok(false);
        };
        let module: CompiledModule = Arc::new(module);

        // 4. Let builtinSetNames be options["builtins"].
        let builtin_set_names = &options.builtins;

        // 5. Let importedStringModule be options["importedStringConstants"].
        let imported_string_module = options.imported_string_constants.as_ref();

        // 6. If validating builtins and imported strings for module with builtinSetNames and importedStringModule returns
        //    false, return false.
        if !validate_builtins_and_imported_strings(cx.vm(), &module, builtin_set_names, imported_string_module) {
            return Ok(false);
        }

        // 7. Return true.
        Ok(true)
    }

    // https://webassembly.github.io/spec/js-api/#dom-webassembly-compile
    pub(crate) fn compile<'w>(
        cx: &mut BrandedCallContext<'w>,
        bytes: BufferSource,
        options: WebAssemblyCompileOptions,
    ) -> WebIdlResult<world::Promise<'w>> {
        // 1. Let stableBytes be a copy of the bytes held by the buffer bytes.
        let stable_bytes = stable_bytes_of(bytes);

        // 2. Asynchronously compile a WebAssembly module from stableBytes using options and return the result.
        let promise = asynchronously_compile_a_webassembly_module(
            cx.vm(),
            cx.realm(),
            stable_bytes,
            options,
            TaskSource::Unspecified,
        );
        Ok(promise.load(cx))
    }

    // https://webassembly.github.io/spec/web-api/index.html#dom-webassembly-compilestreaming
    pub(crate) fn compile_streaming<'w>(
        cx: &mut BrandedCallContext<'w>,
        source: StoredPromise,
        options: WebAssemblyCompileOptions,
    ) -> WebIdlResult<world::Promise<'w>> {
        // The compileStreaming(source, options) method, when invoked, returns the result of compiling a potential
        // WebAssembly response with source using options.
        let promise = compile_a_potential_webassembly_response(cx.vm(), cx.realm(), source, options);
        Ok(promise.load(cx))
    }

    // https://webassembly.github.io/spec/js-api/#dom-webassembly-instantiate
    // https://webassembly.github.io/content-security-policy/js-api/#dom-webassembly-instantiate
    pub(crate) fn instantiate_bytes<'w>(
        cx: &mut BrandedCallContext<'w>,
        bytes: BufferSource,
        import_object: Option<world::Object<'w>>,
        options: WebAssemblyCompileOptions,
    ) -> WebIdlResult<world::Promise<'w>> {
        let vm = cx.vm();
        let realm = cx.realm();

        // 1. Let stableBytes be a copy of the bytes held by the buffer bytes.
        let stable_bytes = stable_bytes_of(bytes);

        // 2. Perform HostEnsureCanCompileWasmBytes()
        crate::web_assembly::host_ensure_can_compile_wasm_bytes(vm, realm)?;

        // 3. Asynchronously compile a WebAssembly module from stableBytes using options and let promiseOfModule be the
        //    result.
        let promise_of_module =
            asynchronously_compile_a_webassembly_module(vm, realm, stable_bytes, options, TaskSource::Unspecified);

        // 4. Instantiate promiseOfModule with imports importObject and return the result.
        let promise =
            instantiate_a_promise_of_a_module(vm, realm, promise_of_module, import_object.map(world::Object::raw));
        Ok(promise.load(cx))
    }

    // https://webassembly.github.io/spec/js-api/#dom-webassembly-instantiate-moduleobject-importobject
    pub(crate) fn instantiate_module<'w>(
        cx: &mut BrandedCallContext<'w>,
        module_object: Ref<Module>,
        import_object: Option<world::Object<'w>>,
        _: Option<world::Value<'w>>,
    ) -> WebIdlResult<world::Promise<'w>> {
        // 1. Asynchronously instantiate the WebAssembly module moduleObject importing importObject, and return the result.
        let promise = asynchronously_instantiate_a_webassembly_module(
            cx.vm(),
            cx.realm(),
            module_object,
            import_object.map(world::Object::raw),
        );
        Ok(promise.load(cx))
    }

    // https://webassembly.github.io/spec/web-api/index.html#dom-webassembly-instantiatestreaming
    pub(crate) fn instantiate_streaming<'w>(
        cx: &mut BrandedCallContext<'w>,
        source: StoredPromise,
        import_object: Option<world::Object<'w>>,
        options: WebAssemblyCompileOptions,
    ) -> WebIdlResult<world::Promise<'w>> {
        // The instantiateStreaming(source, importObject, options) method, when invoked, performs the following steps:

        // 1. Let promiseOfModule be the result of compiling a potential WebAssembly response with source using options.
        let promise_of_module = compile_a_potential_webassembly_response(cx.vm(), cx.realm(), source, options);

        // 2. Return the result of instantiating the promise of a module promiseOfModule with imports importObject.
        let promise = instantiate_a_promise_of_a_module(
            cx.vm(),
            cx.realm(),
            promise_of_module,
            import_object.map(world::Object::raw),
        );
        Ok(promise.load(cx))
    }
}

/// When promiseOfModule settles, https://webassembly.github.io/spec/js-api/#instantiate-a-promise-of-a-module
#[derive(Clone, Copy, Trace)]
struct ModulePromiseSettled {
    promise: StoredPromise,
    import_object: Option<StoredValue>,
}

impl PromiseSteps for ModulePromiseSettled {
    // 2. Upon fulfillment of promiseOfModule with value module:
    fn fulfilled<'p>(
        self,
        cx: &BrandedCallContext<'p>,
        module_value: world::Value<'p>,
    ) -> WebIdlResult<world::Value<'p>> {
        let Self { promise, import_object } = self;
        let module_object = Module::from_value(module_value.raw()).expect("the promise is fulfilled with a Module");

        // 1. Instantiate the WebAssembly module module importing importObject, and let innerPromise be the result.
        let realm = promise.realm();
        let import_object = import_object.map(|object| object.raw().as_object());
        let inner_promise =
            asynchronously_instantiate_a_webassembly_module(cx.vm(), realm, module_object, import_object);

        inner_promise.react(cx.vm(), InnerPromiseSettled { promise, module_object });
        Ok(world::Value::UNDEFINED)
    }

    // 3. Upon rejection of promiseOfModule with reason reason:
    fn rejected<'p>(self, cx: &BrandedCallContext<'p>, reason: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        // 1. Reject promise with reason.
        self.promise.reject(cx.vm(), reason);
        Ok(world::Value::UNDEFINED)
    }
}

/// When innerPromise settles, https://webassembly.github.io/spec/js-api/#instantiate-a-promise-of-a-module
#[derive(Clone, Copy, Trace)]
struct InnerPromiseSettled {
    promise: StoredPromise,
    module_object: Ref<Module>,
}

impl PromiseSteps for InnerPromiseSettled {
    // 2. Upon fulfillment of innerPromise with value instance.
    fn fulfilled<'p>(
        self,
        cx: &BrandedCallContext<'p>,
        instance_value: world::Value<'p>,
    ) -> WebIdlResult<world::Value<'p>> {
        let Self { promise, module_object } = self;
        let instance = crate::web_assembly::implementation_of_value::<Instance>(instance_value.raw())
            .expect("the promise is fulfilled with an Instance");

        // 1. Let result be the WebAssemblyInstantiatedSource value «[ "module" → module, "instance" → instance ]».
        let result = with_call_context(cx.vm(), promise.realm(), |cx| {
            WebAssemblyInstantiatedSource {
                module: module_object,
                instance,
            }
            .into_js(cx)
        })?;

        // 2. Resolve promise with result.
        promise.resolve(cx.vm(), result);
        Ok(world::Value::UNDEFINED)
    }

    // 3. Upon rejection of innerPromise with reason reason.
    fn rejected<'p>(self, cx: &BrandedCallContext<'p>, reason: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        // 1. Reject promise with reason.
        self.promise.reject(cx.vm(), reason);
        Ok(world::Value::UNDEFINED)
    }
}

/// When source settles,
/// https://webassembly.github.io/spec/web-api/index.html#compile-a-potential-webassembly-response
#[derive(Clone, Copy, Trace)]
struct ResponseSourceSettled {
    return_value: StoredPromise,
    options: Gc<EmbedderCell<WebAssemblyCompileOptions>>,
}

impl PromiseSteps for ResponseSourceSettled {
    // 2. Upon fulfillment of source with value unwrappedSource:
    fn fulfilled<'p>(
        self,
        cx: &BrandedCallContext<'p>,
        unwrapped_source: world::Value<'p>,
    ) -> WebIdlResult<world::Value<'p>> {
        let Self { return_value, options } = self;
        let body_promise = match consume_webassembly_response(cx.vm(), return_value, unwrapped_source.raw()) {
            Ok(body_promise) => body_promise,
            Err(throw) => {
                return_value.reject(cx.vm(), throw.value());
                return Ok(world::Value::UNDEFINED);
            }
        };

        body_promise.react(cx.vm(), ResponseBodySettled { return_value, options });
        Ok(world::Value::UNDEFINED)
    }

    // 3. Upon rejection of source with reason reason:
    fn rejected<'p>(self, cx: &BrandedCallContext<'p>, reason: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        // 1. Reject returnValue with reason.
        self.return_value.reject(cx.vm(), reason);
        Ok(world::Value::UNDEFINED)
    }
}

/// When bodyPromise settles,
/// https://webassembly.github.io/spec/web-api/index.html#compile-a-potential-webassembly-response
#[derive(Clone, Copy, Trace)]
struct ResponseBodySettled {
    return_value: StoredPromise,
    options: Gc<EmbedderCell<WebAssemblyCompileOptions>>,
}

impl PromiseSteps for ResponseBodySettled {
    // 9. Upon fulfillment of bodyPromise with value bodyArrayBuffer:
    fn fulfilled<'p>(
        self,
        cx: &BrandedCallContext<'p>,
        body_array_buffer: world::Value<'p>,
    ) -> WebIdlResult<world::Value<'p>> {
        let Self { return_value, options } = self;

        // 1. Let stableBytes be a copy of the bytes held by the buffer bodyArrayBuffer.
        let bytes = crate::bindings::conversions::buffer_source_type_of(body_array_buffer.raw())
            .expect("a body consumed as an ArrayBuffer is one");
        let stable_bytes = stable_bytes_of(bytes);

        // 2. Asynchronously compile the WebAssembly module stableBytes using the networking task source and options
        //    and resolve returnValue with the result.
        let realm = return_value.realm();
        let result = asynchronously_compile_a_webassembly_module(
            cx.vm(),
            realm,
            stable_bytes,
            (*options).clone(),
            TaskSource::Networking,
        );
        return_value.resolve(cx.vm(), result);
        Ok(world::Value::UNDEFINED)
    }

    // 10. Upon rejection of bodyPromise with reason reason:
    fn rejected<'p>(self, cx: &BrandedCallContext<'p>, reason: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        // 1. Reject returnValue with reason.
        self.return_value.reject(cx.vm(), reason);
        Ok(world::Value::UNDEFINED)
    }
}
