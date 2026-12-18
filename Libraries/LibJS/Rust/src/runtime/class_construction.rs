/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16FlyString;
use libgc_api::Trace;
use libjs_abi::ClassElementKind;

use crate::bytecode::class_blueprint::{ClassBlueprint, ClassElementDescriptor};
use crate::bytecode::executable::Executable;
use crate::gc::root::MarkedVec;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::environment::{Environment, PrivateEnvironment};
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::call_function_object;
use crate::runtime::accessor::Accessor;
use crate::runtime::class_field_definition::{ClassElementName, ClassFieldDefinition, ClassFieldInitializer};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::ecmascript_function_object::EcmascriptFunctionObject;
use crate::runtime::environment::InitializeBindingHint;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::object::{PrivateElement, PrivateElementKind};
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::property_descriptor::PropertyDescriptor;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::shared_function_instance_data::ClassFieldInitializerName;

fn resolve_element_key(
    vm: &Vm,
    descriptor: &ClassElementDescriptor,
    private_environment: Option<Gc<PrivateEnvironment>>,
    computed_keys: &mut core::slice::Iter<'_, Value>,
) -> ThrowCompletionOr<ClassElementName> {
    if let Some(identifier) = &descriptor.identifier {
        if descriptor.is_private {
            let private_environment =
                private_environment.expect("a class with private elements has a private environment");
            return Ok(ClassElementName::PrivateName(
                private_environment.resolve_private_identifier(identifier),
            ));
        }
        return Ok(ClassElementName::PropertyKey(PropertyKey::from(identifier.clone())));
    }
    let property_key = *computed_keys.next().expect("each computed element has a key");
    assert!(!property_key.is_object());
    Ok(ClassElementName::PropertyKey(PropertyKey::from_value(
        vm,
        property_key,
    )?))
}

/// The values of the class heritage of a class being defined.
pub struct ClassHeritage {
    pub super_class: Value,
    pub proto_parent: Value,
}

/// https://tc39.es/ecma262/#sec-runtime-semantics-classdefinitionevaluation
pub fn class_proto_parent(vm: &Vm, super_class: Value) -> ThrowCompletionOr<Value> {
    // 8. Else,
    // f. If superclass is null, then
    if super_class.is_null() {
        // i. Let protoParent be null.
        return Ok(Value::NULL);
    }
    // g. Else if IsConstructor(superclass) is false, then
    if !super_class.is_constructor() {
        // i. Throw a TypeError exception.
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::ClassExtendsValueNotAConstructorOrNull,
            &[&super_class],
        );
    }
    // h. Else,
    // i. Let protoParent be ? Get(superclass, "prototype").
    let proto_parent = super_class.get(vm, &NAMES.prototype)?;
    // ii. If protoParent is not an Object and protoParent is not null, throw a TypeError exception.
    if !proto_parent.is_object() && !proto_parent.is_null() {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::ClassExtendsValueInvalidPrototype,
            &[&proto_parent],
        );
    }
    Ok(proto_parent)
}

#[derive(Clone, Trace)]
enum StaticElement {
    Field(ClassFieldDefinition),
    Block(Gc<EcmascriptFunctionObject>),
}

/// ClassDefinitionEvaluation from the class's blueprint, which `executable` holds and keeps alive.
#[allow(clippy::too_many_arguments)]
pub fn construct_class(
    vm: &Vm,
    blueprint: &ClassBlueprint,
    executable: Gc<Executable>,
    class_environment: Option<Gc<Environment>>,
    heritage: Option<ClassHeritage>,
    element_keys: &[Value],
    binding_name: Option<&Utf16FlyString>,
    class_name: &ClassElementName,
) -> ThrowCompletionOr<Gc<EcmascriptFunctionObject>> {
    let realm = vm.current_realm().expect("there is a current realm");

    let private_environment = vm.running_execution_context_ref().private_environment();

    let mut proto_parent = Some(realm.object_prototype());
    let mut constructor_parent = realm.function_prototype();

    if let Some(heritage) = heritage {
        // NB: The bytecode performs the steps that check the heritage, before evaluating the class elements.
        if heritage.proto_parent.is_null() {
            proto_parent = None;
        } else {
            proto_parent = Some(heritage.proto_parent.as_object());
        }
        if !heritage.super_class.is_null() {
            constructor_parent = heritage.super_class.as_object();
        }
    }

    let prototype = Object::create_prototype(vm, realm, proto_parent);

    // FIXME: Step 14.a is done in the parser. By using a synthetic super(...args) which does not call @@iterator of %Array.prototype%
    let constructor_shared_data = executable.shared_function_data(blueprint.constructor_shared_function_data_index);
    let class_constructor = EcmascriptFunctionObject::create_from_function_data(
        vm,
        realm,
        constructor_shared_data,
        class_environment,
        private_environment,
    );

    class_constructor.set_inferred_name(vm, class_name, None);
    class_constructor.set_home_object_of_class_constructor(prototype);
    class_constructor.define_direct_property(
        vm,
        &NAMES.prototype,
        Value::from_object(prototype),
        PropertyAttributes::new(0),
    );
    class_constructor.internal_set_prototype_of(vm, Some(constructor_parent))?;

    prototype.define_direct_property(
        vm,
        &NAMES.constructor,
        Value::from_object(class_constructor),
        PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE),
    );

    let create_method = |shared_data, home_object| {
        EcmascriptFunctionObject::create_method(
            vm,
            realm,
            shared_data,
            class_environment,
            private_environment,
            home_object,
        )
    };

    let static_private_methods: MarkedVec<PrivateElement> = MarkedVec::new(vm);
    let instance_private_methods: MarkedVec<PrivateElement> = MarkedVec::new(vm);
    let static_elements: MarkedVec<StaticElement> = MarkedVec::new(vm);

    let mut computed_keys = element_keys.iter();
    for descriptor in &blueprint.elements {
        let home_object: Gc<Object> = if descriptor.is_static {
            class_constructor.upcast()
        } else {
            prototype
        };

        match descriptor.kind {
            ClassElementKind::Method | ClassElementKind::Getter | ClassElementKind::Setter => {
                let element_name = resolve_element_key(vm, descriptor, private_environment, &mut computed_keys)?;

                let shared_data = executable.shared_function_data(
                    descriptor
                        .shared_function_data_index
                        .expect("a method has shared function data"),
                );
                let method_function = create_method(shared_data, home_object);
                let method_value = Value::from_object(method_function);
                let (prefix, getter, setter) = match descriptor.kind {
                    ClassElementKind::Getter => (Some("get"), Some(method_function.upcast()), None),
                    ClassElementKind::Setter => (Some("set"), None, Some(method_function.upcast())),
                    _ => (None, None, None),
                };
                let is_accessor = matches!(descriptor.kind, ClassElementKind::Getter | ClassElementKind::Setter);
                method_function.set_inferred_name(vm, &element_name, prefix);

                match &element_name {
                    ClassElementName::PropertyKey(property_key) => {
                        let mut property_descriptor = PropertyDescriptor {
                            value: (!is_accessor).then_some(method_value),
                            get: getter.map(Some),
                            set: setter.map(Some),
                            writable: (!is_accessor).then_some(true),
                            enumerable: Some(false),
                            configurable: Some(true),
                            ..Default::default()
                        };
                        home_object.define_property_or_throw(vm, property_key, &mut property_descriptor)?;
                    }
                    ClassElementName::PrivateName(private_name) => {
                        let container = if descriptor.is_static {
                            &static_private_methods
                        } else {
                            &instance_private_methods
                        };

                        let private_element = if is_accessor {
                            PrivateElement {
                                key: private_name.clone(),
                                kind: PrivateElementKind::Accessor,
                                value: Value::from_accessor(Accessor::create(vm, getter, setter, None)),
                            }
                        } else {
                            PrivateElement {
                                key: private_name.clone(),
                                kind: PrivateElementKind::Method,
                                value: method_value,
                            }
                        };

                        // Merge accessor pairs.
                        let mut added_to_existing = false;
                        for index in 0..container.len() {
                            let existing = container.get(index).expect("the index is in bounds");
                            if existing.key == private_element.key {
                                assert!(existing.kind == PrivateElementKind::Accessor);
                                assert!(private_element.kind == PrivateElementKind::Accessor);
                                let accessor = private_element.value.as_accessor();
                                if accessor.getter(vm).is_none() {
                                    existing.value.as_accessor().set_setter(accessor.setter(vm));
                                } else {
                                    existing.value.as_accessor().set_getter(accessor.getter(vm));
                                }
                                added_to_existing = true;
                            }
                        }

                        if !added_to_existing {
                            container.push(private_element);
                        }
                    }
                }
            }

            ClassElementKind::Field => {
                let element_name = resolve_element_key(vm, descriptor, private_environment, &mut computed_keys)?;

                let mut initializer = ClassFieldInitializer::Empty;
                if let Some(literal_value) = descriptor.literal_value {
                    initializer = ClassFieldInitializer::Value(literal_value);
                } else if let Some(shared_function_data_index) = descriptor.shared_function_data_index {
                    let shared_data = executable.shared_function_data(shared_function_data_index);
                    let has_computed_name = matches!(
                        shared_data.class_field_initializer_name(),
                        ClassFieldInitializerName::Empty
                    );

                    let function = create_method(shared_data, home_object);
                    if has_computed_name {
                        let ClassElementName::PropertyKey(key) = &element_name else {
                            unreachable!("a private name is never computed");
                        };
                        function
                            .set_class_field_initializer_name(vm, ClassFieldInitializerName::PropertyKey(key.clone()));
                    }
                    initializer = ClassFieldInitializer::Function(function);
                }

                let field = ClassFieldDefinition {
                    name: element_name,
                    initializer,
                };

                if descriptor.is_static {
                    static_elements.push(StaticElement::Field(field));
                } else {
                    class_constructor.add_field(vm, field);
                }
            }

            ClassElementKind::StaticInitializer => {
                let shared_data = executable.shared_function_data(
                    descriptor
                        .shared_function_data_index
                        .expect("a static initializer has shared function data"),
                );
                static_elements.push(StaticElement::Block(create_method(shared_data, home_object)));
            }
        }
    }

    if let Some(binding_name) = binding_name {
        class_environment
            .expect("a class with a binding has a class environment")
            .initialize_binding(
                vm,
                binding_name,
                Value::from_object(class_constructor),
                InitializeBindingHint::Normal,
            )
            .must();
    }

    for index in 0..instance_private_methods.len() {
        class_constructor.add_private_method(vm, instance_private_methods.get(index).expect("the index is in bounds"));
    }

    for index in 0..static_private_methods.len() {
        class_constructor
            .private_method_or_accessor_add(vm, &static_private_methods.get(index).expect("the index is in bounds"))?;
    }

    for index in 0..static_elements.len() {
        match static_elements.get(index).expect("the index is in bounds") {
            StaticElement::Field(field) => class_constructor.define_field(vm, &field)?,
            StaticElement::Block(static_block_function) => {
                // We discard any value returned here.
                call_function_object(
                    vm,
                    static_block_function.upcast(),
                    Value::from_object(class_constructor),
                    &[],
                )?;
            }
        }
    }

    Ok(class_constructor)
}
