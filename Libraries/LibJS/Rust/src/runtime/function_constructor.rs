/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16String;
use liballocator::Vector;
use libgc_api::Trace;

use crate::compile::ParsedDynamicFunction;
use crate::gc::class::{GcCell, define_cell};
use crate::gc::root::MarkedVec;
use crate::interpreter::vm::{CompilationType, Vm};
use crate::layout::cell::Gc;
use crate::layout::function_object::EcmascriptFunctionObject;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::parser_error::ParserError;
use crate::runtime::abstract_operations::{IntrinsicDefaultPrototype, get_prototype_from_constructor};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::ErrorKind;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::intrinsics::Intrinsics;
use crate::runtime::native_function::{NativeFunction, define_native_function_class};
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::realm::Realm;
use crate::runtime::shared_function_instance_data::{FunctionKind, SharedFunctionInstanceData};
use crate::source_code::SourceCode;
use crate::utf16::Utf16View;

#[repr(C)]
#[derive(Trace)]
pub struct FunctionConstructor {
    base: NativeFunction,
}

define_native_function_class!(
    FunctionConstructor,
    initialize: FunctionConstructor::initialize,
    call: FunctionConstructor::call,
    construct: FunctionConstructor::construct
);

impl FunctionConstructor {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<FunctionConstructor> {
        realm.create_object(vm, |_| FunctionConstructor {
            base: NativeFunction::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                realm.function_prototype(),
                Some(NAMES.Function.as_string().clone()),
            ),
        })
    }

    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        // 20.2.2.2 Function.prototype, https://tc39.es/ecma262/#sec-function.prototype
        object.define_direct_property(
            vm,
            &NAMES.prototype,
            Value::from_object(realm.function_prototype()),
            PropertyAttributes::new(0),
        );

        object.define_direct_property(
            vm,
            &NAMES.length,
            Value::from_i32(1),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );
    }

    // 20.2.1.1.1 CreateDynamicFunction ( ctor, newTarget, kind, paramArgs, bodyArg ), https://tc39.es/ecma262/#sec-createdynamicfunction
    pub fn create_dynamic_function(
        vm: &Vm,
        constructor: Gc<FunctionObject>,
        new_target: Option<Gc<FunctionObject>>,
        kind: FunctionKind,
        parameter_args: &[Value],
        body_arg: Value,
    ) -> ThrowCompletionOr<Gc<EcmascriptFunctionObject>> {
        // 1. If newTarget is undefined, set newTarget to ctor.
        let new_target = new_target.unwrap_or(constructor);

        let prefix: &str;
        let fallback_prototype: IntrinsicDefaultPrototype;

        match kind {
            // 2. If kind is normal, then
            FunctionKind::Normal => {
                // a. Let prefix be "function".
                prefix = "function";

                // b. Let exprGrammar be the grammar symbol FunctionExpression.
                // c. Let bodyGrammar be the grammar symbol FunctionBody[~Yield, ~Await].
                // d. Let paramGrammar be the grammar symbol FormalParameters[~Yield, ~Await].

                // e. Let fallbackProto be "%Function.prototype%".
                fallback_prototype = Intrinsics::function_prototype;
            }

            // 3. Else if kind is generator, then
            FunctionKind::Generator => {
                // a. Let prefix be "function*".
                prefix = "function*";

                // b. Let exprGrammar be the grammar symbol GeneratorExpression.
                // c. Let bodyGrammar be the grammar symbol GeneratorBody.
                // d. Let paramGrammar be the grammar symbol FormalParameters[+Yield, ~Await].

                // e. Let fallbackProto be "%GeneratorFunction.prototype%".
                fallback_prototype = Intrinsics::generator_function_prototype;
            }

            // 4. Else if kind is async, then
            FunctionKind::Async => {
                // a. Let prefix be "async function".
                prefix = "async function";

                // b. Let exprGrammar be the grammar symbol AsyncFunctionExpression.
                // c. Let bodyGrammar be the grammar symbol AsyncFunctionBody.
                // d. Let paramGrammar be the grammar symbol FormalParameters[~Yield, +Await].

                // e. Let fallbackProto be "%AsyncFunction.prototype%".
                fallback_prototype = Intrinsics::async_function_prototype;
            }

            // 5. Else,
            FunctionKind::AsyncGenerator => {
                // a. Assert: kind is async-generator.

                // b. Let prefix be "async function*".
                prefix = "async function*";

                // c. Let exprGrammar be the grammar symbol AsyncGeneratorExpression.
                // d. Let bodyGrammar be the grammar symbol AsyncGeneratorBody.
                // e. Let paramGrammar be the grammar symbol FormalParameters[+Yield, +Await].

                // f. Let fallbackProto be "%AsyncGeneratorFunction.prototype%".
                fallback_prototype = Intrinsics::async_generator_function_prototype;
            }
        }

        // 6. Let argCount be the number of elements in paramArgs.
        let arg_count = parameter_args.len();

        // 7. Let paramStrings be a new empty List.
        let mut parameter_strings = Vec::with_capacity(arg_count);

        // 8. For each element arg of paramArgs, do
        for arg in parameter_args {
            // a. If arg is an Object, let paramString be HostGetCodeForEval(arg); else let paramString be no-code.
            let code = if arg.is_object() {
                vm.host_get_code_for_eval()(vm, &arg.as_object())
            } else {
                None
            };

            // b. If paramString is no-code, set paramString to ? ToString(arg).
            let parameter_string = match code {
                Some(code) => code.utf16_string(),
                None => arg.to_utf16_string(vm)?,
            };

            // c. Append paramString to paramStrings.
            parameter_strings.push(parameter_string);
        }

        // 9. If bodyArg is an Object, let bodyString be HostGetCodeForEval(bodyArg); else let bodyString be no-code.
        let body_code = if body_arg.is_object() {
            vm.host_get_code_for_eval()(vm, &body_arg.as_object())
        } else {
            None
        };

        // 10. If bodyString is no-code, set bodyString to ? ToString(bodyArg).
        let body_string = match body_code {
            Some(code) => code.utf16_string(),
            None => body_arg.to_utf16_string(vm)?,
        };

        // 11. Let currentRealm be the current Realm Record.
        let realm = vm.current_realm().expect("a dynamic function is created in a realm");

        // 12. Let joinedParamsString be the empty String.
        let mut parameters_string: Vector<u16> = Vector::new();

        // 13. If argCount > 0, then
        //     a. Set joinedParamsString to paramStrings[0].
        //     b. Let k be 1.
        //     c. Repeat, while k < argCount,
        //         i. Let nextArgString be paramStrings[k].
        //         ii. Set joinedParamsString to the string-concatenation of joinedParamsString, "," (a comma), and nextArgString.
        //         iii. Set k to k + 1.
        for (index, parameter_string) in parameter_strings.iter().enumerate() {
            if index > 0 {
                parameters_string.push(u16::from(b','));
            }
            Utf16View::of_string(parameter_string).append_to(&mut parameters_string);
        }

        // 14. Let bodyParseString be the string-concatenation of 0x000A (LINE FEED), bodyString, and 0x000A (LINE FEED).
        let mut body_parse_string: Vector<u16> = Vector::from([u16::from(b'\n')]);
        Utf16View::of_string(&body_string).append_to(&mut body_parse_string);
        body_parse_string.push(u16::from(b'\n'));

        // 15. Let sourceString be the string-concatenation of prefix, " anonymous(", joinedParamsString, 0x000A (LINE FEED), ") {", bodyParseString, and "}".
        let mut source_text: Vector<u16> = prefix.encode_utf16().collect();
        source_text.extend(" anonymous(".encode_utf16());
        source_text.extend_from_slice(&parameters_string);
        source_text.extend("\n) {".encode_utf16());
        source_text.extend_from_slice(&body_parse_string);
        source_text.push(u16::from(b'}'));
        let source_text = Utf16String::from_utf16(&source_text);

        // 16. Perform ? HostEnsureCanCompileStrings(currentRealm, paramStrings, bodyString, sourceString, function, paramArgs, bodyArg).
        vm.host_ensure_can_compile_strings()(
            vm,
            realm,
            &parameter_strings,
            Utf16View::of_string(&body_string),
            Utf16View::of_string(&source_text),
            CompilationType::Function,
            parameter_args,
            body_arg,
        )?;

        // 17. Let sourceText be StringToCodePoints(sourceString).
        // NB: compile_dynamic_function() performs steps 18 to 25.
        let function_data =
            match compile_dynamic_function(vm, &source_text, &parameters_string, &body_parse_string, kind) {
                Ok(function_data) => function_data,
                Err(parser_error) => {
                    return vm.throw_completion_with_message(ErrorKind::SyntaxError, parser_error.to_string());
                }
            };
        if let Some(source_code) = function_data.source_code() {
            source_code.set_has_muted_errors(vm.is_running_code_with_muted_errors());
        }

        // 26. Let funcProto be ? GetPrototypeFromConstructor(newTarget, fallbackProto).
        let prototype = get_prototype_from_constructor(vm, new_target, fallback_prototype)?;

        // 27. Let envRecord be currentRealm.[[GlobalEnv]].
        let environment = realm.global_environment();

        // 28. Let privateEnv be null.
        let private_environment = None;

        // 29. Let func be OrdinaryFunctionCreate(funcProto, sourceText, params, body, non-lexical-this, envRecord, privateEnv).
        let function = EcmascriptFunctionObject::create_from_function_data_with_prototype(
            vm,
            realm,
            function_data,
            Some(environment.upcast()),
            private_environment,
            prototype,
        );

        // FIXME: Remove the name argument from create() and do this instead.
        // 30. Perform SetFunctionName(func, "anonymous").

        // 31. If kind is generator, then
        //     a. Let protoProto be OrdinaryObjectCreate(%GeneratorPrototype%).
        //     b. Perform ! DefinePropertyOrThrow(func, "prototype", PropertyDescriptor { [[Value]]: protoProto, [[Writable]]: true, [[Enumerable]]: false, [[Configurable]]: false }).
        // 32. Else if kind is async-generator, then
        //     a. Let protoProto be OrdinaryObjectCreate(%AsyncGeneratorPrototype%).
        //     b. Perform ! DefinePropertyOrThrow(func, "prototype", PropertyDescriptor { [[Value]]: protoProto, [[Writable]]: true, [[Enumerable]]: false, [[Configurable]]: false }).
        // AD-HOC: EcmascriptFunctionObject::initialize performs steps 31 and 32 when creating the function above.

        // 33. Else if kind is normal, then
        //     a. Perform MakeConstructor(func).
        // NB: Normal functions make their "prototype" property the first time something looks for it (see
        //     EcmascriptFunctionObject::instantiate_lazy_prototype()).

        // 34. NOTE: Functions whose kind is async are not constructable and do not have a [[Construct]] internal method or a "prototype" property.

        // 35. Return func.
        Ok(function)
    }

    /// The steps that Function(), AsyncFunction(), GeneratorFunction() and AsyncGeneratorFunction() share: creates a
    /// function of the kind from the arguments of the running constructor.
    pub(crate) fn construct_dynamic_function(
        vm: &Vm,
        new_target: Gc<FunctionObject>,
        kind: FunctionKind,
    ) -> ThrowCompletionOr<Gc<Object>> {
        let marked_arguments = MarkedVec::with_capacity(vm, vm.argument_count());
        for index in 0..vm.argument_count() {
            marked_arguments.push(vm.argument(index));
        }
        let arguments = marked_arguments.values();

        let parameter_args = &arguments[..arguments.len().saturating_sub(1)];

        let constructor = vm
            .active_function_object()
            .expect("a native function is the active function object");

        let body_arg = arguments
            .last()
            .copied()
            .unwrap_or_else(|| Value::from_string(vm.empty_string()));

        Ok(Self::create_dynamic_function(vm, constructor, Some(new_target), kind, parameter_args, body_arg)?.upcast())
    }

    // 20.2.1.1 Function ( p1, p2, … , pn, body ), https://tc39.es/ecma262/#sec-function-p1-p2-pn-body
    fn call(function: &NativeFunction, vm: &Vm) -> ThrowCompletionOr<Value> {
        Ok(Value::from_object(Self::construct(
            function,
            vm,
            function.as_function_object_gc(),
        )?))
    }

    // 20.2.1.1 Function ( ...parameterArgs, bodyArg ), https://tc39.es/ecma262/#sec-function-p1-p2-pn-body
    fn construct(_: &NativeFunction, vm: &Vm, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        // 1. Let C be the active function object.
        // 2. If bodyArg is not present, set bodyArg to the empty String.
        // 3. Return ? CreateDynamicFunction(C, NewTarget, normal, parameterArgs, bodyArg).
        Self::construct_dynamic_function(vm, new_target, FunctionKind::Normal)
    }
}

/// Steps 18 to 25 of CreateDynamicFunction, which RustIntegration::compile_dynamic_function performs: the shared data of
/// the function `source_text` defines, after checking its parameters and its body on their own, or the first error any
/// of these steps reports, which CreateDynamicFunction throws as a SyntaxError. Hosts compile event handlers and
/// WebDriver scripts through this as well.
pub fn compile_dynamic_function(
    vm: &Vm,
    source_text: &Utf16String,
    parameters_string: &[u16],
    body_parse_string: &[u16],
    kind: FunctionKind,
) -> Result<Gc<SharedFunctionInstanceData>, ParserError> {
    let result = crate::compile::parse_dynamic_function(source_text, parameters_string, body_parse_string, kind);
    let ParsedDynamicFunction {
        description,
        source_url,
    } = match result {
        Ok(function) => function,
        Err(errors) => {
            let error = errors.first().expect("a failed compilation reports an error");
            return Err(ParserError {
                message: error.message.clone(),
                line: error.line,
                column: error.column,
            });
        }
    };

    let source_code = SourceCode::create_for_dynamic_code(source_url, source_text);
    let function_data = SharedFunctionInstanceData::create(vm, &description, false, Some(&source_code));
    function_data.set_source_text_owner(source_text.clone());
    Ok(function_data)
}
