/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;
use core::ops::{ControlFlow, Range};
use std::collections::HashSet;

use ak::{Utf16FlyString, Utf16String};
use libgc_api::Trace;
pub use libjs_abi::PropertyKind;
use libjs_abi::{Builtin, PutKind};
use libsnapshot_rust::{Field, Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};
use smallvec::SmallVec;

use crate::bytecode::executable::PropertyLookupCache;
use crate::bytecode::property_access::{
    CallAccessors, Strict, get_by_value_with_keyed_cache, get_with_property_lookup_cache, put_by_property_key,
};
use crate::gc::class::{Class, Extends, GcCell, cast_ref, class_at, define_cell};
use crate::gc::defer_gc::DeferGc;
use crate::gc::heap::{Heap, RuntimeClassAllocator, SizeClassAllocator};
use crate::gc::root::MarkedVec;
use crate::gc::visitor::{EdgeStores, Visitor};
use crate::gc::weak::GcWeak;
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellKind, CellState, Gc};
use crate::layout::execution_context::ExecutionContext;
use crate::layout::function_object::{EcmascriptFunctionObject, FunctionObject, SharedFunctionInstanceData};
use crate::layout::member::Member;
pub use crate::layout::object::{INDEXED_ELEMENTS_HEADER_SIZE, IndexedStorageKind, Object, object_flag};
use crate::layout::shape::MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY;
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::abstract_operations::{
    add_property_from_descriptor, call, call_function_object, function_object_as_object,
    get_prototype_from_constructor, validate_and_apply_property_descriptor,
};
use crate::runtime::accessor::{Accessor, AccessorPart, NativeAccessor, NativeAccessorFunctions};
use crate::runtime::array::{ARRAY_OBJECT_METHODS, Array};
use crate::runtime::class_field_definition::{ClassElementName, ClassFieldDefinition, ClassFieldInitializer};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::ecmascript_function_object::as_ecmascript_function_object;
use crate::runtime::error::{ErrorKind, error_data_of_error};
use crate::runtime::error_data::ErrorData;
use crate::runtime::error_types::ErrorType;
use crate::runtime::indexed_properties::{IndexedDictionary, ValueAndAttributes};
use crate::runtime::intrinsics::function_of_builtin_file;
use crate::runtime::native_function::{NativeFunctionMethods, RawNativeFunction};
use crate::runtime::native_javascript_backed_function::NativeJavaScriptBackedFunction;
use crate::runtime::object_prototype::ObjectPrototype;
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::private_environment::PrivateName;
use crate::runtime::property_attributes::{Attribute, DEFAULT_ATTRIBUTES, PropertyAttributes};
use crate::runtime::property_descriptor::{DescriptorFieldCache, PropertyDescriptor, to_property_descriptor};
use crate::runtime::property_key::{NonSymbolPropertyKey, PropertyKey};
use crate::runtime::proxy_object::ProxyObject;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::shape::{CopyFacts, CopyMove, CopyPlan, Shape};
use crate::runtime::special_property_cache::{self, SpecialPropertyKey};
use crate::runtime::static_properties::{StaticPropertyTable, StaticPropertyValue};
use crate::runtime::symbol::Symbol;
use crate::runtime::typed_array::{TYPED_ARRAY_BASE_METHODS, TypedArrayBase};
use crate::runtime::value::{PreferredType, same_value};
use crate::runtime::value_storage;
use crate::snapshot::PropertyValue;
use crate::utf16::{Utf16View, to_utf16_fly_string};

/// The PropertyKind that an iterator keeps, which a page that is saved has as well.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct IterationKind(pub PropertyKind);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Snapshot)]
pub enum PrivateElementKind {
    Field,
    Method,
    Accessor,
}

/// A PrivateElement record, as class definitions collect them. Objects keep theirs as properties (see
/// `private_element_find`).
#[derive(Clone, Debug, Trace)]
pub struct PrivateElement {
    pub key: PrivateName,
    #[gc(untraced)]
    pub kind: PrivateElementKind,
    pub value: Value,
}

impl SnapshotField for PrivateElement {
    fn wire() -> Wire {
        Wire::Record(vec![
            Field::new("[[Key]]", PrivateName::wire()),
            Field::new("[[Kind]]", PrivateElementKind::wire()),
            Field::new("[[Value]]", PropertyValue::wire()),
        ])
    }

    fn write(&self, writer: &mut Writer<'_>) {
        self.key.write(writer);
        self.kind.write(writer);
        PropertyValue(self.value).write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        Ok(Self {
            key: PrivateName::read(loader)?,
            kind: PrivateElementKind::read(loader)?,
            value: PropertyValue::read(loader)?.0,
        })
    }
}

/// How the own enumerable properties of an object are put on another object.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CopyPropertiesWith {
    /// With [[Set]], as Object.assign does.
    Set,
    /// With CreateDataPropertyOrThrow, as CopyDataProperties does.
    CreateDataProperty,
}

// Non-standard: This is information optionally returned by object property access functions.
//               It can be used to implement inline caches for property lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheableGetPropertyMetadataType {
    NotCacheable,
    GetOwnProperty,
    GetPropertyInPrototypeChain,
    GetMissingProperty,
}

#[derive(Clone, Copy)]
pub struct CacheableGetPropertyMetadata {
    pub r#type: CacheableGetPropertyMetadataType,
    pub property_offset: Option<u32>,
    pub prototype: Option<Gc<Object>>,
    pub property_absence_is_cacheable: bool,
    pub allow_cached_accessors: bool,
    /// Whether every access that uses the cache reads from the object its entries are for, which can then hold the
    /// value an accessor of its prototype chain cached on it: a GetPropertyInPrototypeChain entry without a prototype.
    pub receiver_values_are_cacheable: bool,
}

impl Default for CacheableGetPropertyMetadata {
    fn default() -> Self {
        Self {
            r#type: CacheableGetPropertyMetadataType::NotCacheable,
            property_offset: None,
            prototype: None,
            property_absence_is_cacheable: true,
            allow_cached_accessors: true,
            receiver_values_are_cacheable: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheableSetPropertyMetadataType {
    NotCacheable,
    AddOwnProperty,
    ChangeOwnProperty,
    ChangePropertyInPrototypeChain,
}

#[derive(Clone, Copy)]
pub struct CacheableSetPropertyMetadata {
    pub r#type: CacheableSetPropertyMetadataType,
    pub property_offset: Option<u32>,
    pub prototype: Option<Gc<Object>>,
    pub writes_data_property: bool,
}

impl Default for CacheableSetPropertyMetadata {
    fn default() -> Self {
        Self {
            r#type: CacheableSetPropertyMetadataType::NotCacheable,
            property_offset: None,
            prototype: None,
            writes_data_property: false,
        }
    }
}

/// What [[Set]] returns: true for `Succeeded`, and false for the others, which tell errors why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SetResult {
    // NB: The hooks of host objects may return a bool instead, so these two have the values of one.
    Refused = 0,
    Succeeded = 1,
    RefusedByProxyTrap,
    RefusedForGetterOnlyProperty,
    RefusedForNonExtensibleObject,
    RefusedForReadOnlyProperty,
}

impl SetResult {
    pub fn succeeded(self) -> bool {
        self == Self::Succeeded
    }
}

impl From<bool> for SetResult {
    fn from(succeeded: bool) -> Self {
        if succeeded { Self::Succeeded } else { Self::Refused }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntegrityLevel {
    Sealed,
    Frozen,
}

impl IntegrityLevel {
    /// Accessor properties have the writable bit clear (see attributes_for()).
    pub(super) fn allows(self, attributes: PropertyAttributes) -> bool {
        !attributes.is_configurable() && (self == Self::Sealed || !attributes.is_writable())
    }

    pub(super) fn apply_to(self, attributes: &mut PropertyAttributes) {
        attributes.set_configurable(false);
        if self == Self::Frozen {
            attributes.set_writable(false);
        }
    }
}

impl IndexedStorageKind {
    pub(crate) fn is_packed(self) -> bool {
        matches!(self, Self::Packed | Self::Shared | Self::Sealed | Self::Frozen)
    }

    fn has_dense_storage(self) -> bool {
        !matches!(self, Self::None | Self::Dictionary)
    }

    pub(crate) fn has_default_attributes(self) -> bool {
        matches!(self, Self::None | Self::Packed | Self::Shared | Self::Holey)
    }

    fn with_holes(self) -> Self {
        match self {
            Self::None | Self::Packed | Self::Shared => Self::Holey,
            Self::Sealed => Self::HoleySealed,
            Self::Frozen => Self::HoleyFrozen,
            _ => self,
        }
    }

    pub(crate) fn dense_attributes(self) -> PropertyAttributes {
        match self {
            Self::Sealed | Self::HoleySealed => PropertyAttributes::new(Attribute::ENUMERABLE | Attribute::WRITABLE),
            Self::Frozen | Self::HoleyFrozen => PropertyAttributes::new(Attribute::ENUMERABLE),
            _ => DEFAULT_ATTRIBUTES,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShouldThrowExceptions {
    No,
    Yes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MayInterfereWithIndexedPropertyAccess {
    No,
    Yes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyLookupPhase {
    OwnProperty,
    PrototypeChain,
}

/// Keep visited objects rooted so that running a getter or proxy trap cannot recycle their addresses.
pub(crate) struct SeenObjects<'vm> {
    objects: MarkedVec<'vm, Gc<Object>>,
    addresses: HashSet<usize>,
}

impl<'vm> SeenObjects<'vm> {
    pub(crate) fn new(vm: &'vm Vm) -> Self {
        Self {
            objects: MarkedVec::new(vm),
            addresses: HashSet::new(),
        }
    }

    pub(crate) fn insert(&mut self, object: Gc<Object>) -> bool {
        if !self.addresses.insert(object.as_ptr().addr()) {
            return false;
        }
        self.objects.push(object);
        true
    }

    pub(crate) fn len(&self) -> usize {
        self.addresses.len()
    }

    pub(crate) fn clear(&mut self) {
        self.addresses.clear();
        self.objects.clear();
    }
}

/// What FunctionObject::get_stack_frame_info reports: the frame a call to the function needs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StackFrameInfo {
    pub registers_and_locals_count: u32,
    pub constant_count: u32,
    pub argument_count: u32,
}

pub type InternalDefineOwnProperty = fn(
    &Object,
    &Vm,
    &PropertyKey,
    &mut PropertyDescriptor,
    Option<&Option<PropertyDescriptor>>,
) -> ThrowCompletionOr<bool>;

pub type InternalGet = fn(
    &Object,
    &Vm,
    &PropertyKey,
    Value,
    Option<&mut CacheableGetPropertyMetadata>,
    PropertyLookupPhase,
) -> ThrowCompletionOr<Value>;

pub type IndexOfObject = fn(&Object, Gc<Object>, Range<u32>) -> Value;
pub type GetOwnIndex = fn(&Object, u32) -> ThrowCompletionOr<Value>;

pub type InternalSet = fn(
    &Object,
    &Vm,
    &PropertyKey,
    Value,
    Value,
    Option<&mut CacheableSetPropertyMetadata>,
    PropertyLookupPhase,
) -> ThrowCompletionOr<SetResult>;

/// [[SetPrototypeOf]].
pub type InternalSetPrototypeOf = fn(&Object, &Vm, Option<Gc<Object>>) -> ThrowCompletionOr<bool>;

/// [[HasProperty]] and [[Delete]].
pub type InternalPropertyKeyPredicate = fn(&Object, &Vm, &PropertyKey) -> ThrowCompletionOr<bool>;

/// [[OwnPropertyKeys]].
pub type InternalOwnPropertyKeys = for<'vm> fn(&Object, &'vm Vm) -> ThrowCompletionOr<MarkedVec<'vm, Value>>;

/// [[Call]], given the callee's frame with the arguments in place and the this value.
pub type InternalCall = fn(&Object, &Vm, &ExecutionContext, Value) -> ThrowCompletionOr<Value>;

/// [[Construct]], given the callee's frame with the arguments in place and the new target.
pub type InternalConstruct = fn(&Object, &Vm, &ExecutionContext, Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>>;

/// The internal methods of a class of objects, and the methods of function objects that calls go through. Exotic
/// objects override some of them, as in `ObjectMethods { internal_get: Some(...), ..ORDINARY_OBJECT_METHODS }`.
/// An internal method is `None` where it is the ordinary one, which its dispatch calls instead. Whether an object has
/// an ordinary internal method is whether it is `None`: the addresses of functions tell nothing, since the compiler
/// may give one function several and several functions one.
pub struct ObjectMethods {
    /// What Realm::create_object() runs once it allocates an object, which defines the properties of built-in objects.
    /// Subclasses call the method of the class they extend first.
    pub initialize: fn(&Object, &Vm, Gc<Realm>),
    /// [[GetPrototypeOf]], unless it is OrdinaryGetPrototypeOf, which returns the prototype of the object's shape. JIT
    /// code walks prototype chains as long as their objects have none.
    pub internal_get_prototype_of: Option<InternalGetPrototypeOf>,
    pub internal_set_prototype_of: Option<InternalSetPrototypeOf>,
    /// [[IsExtensible]], unless it is OrdinaryIsExtensible, which reads whether the object is extensible.
    pub internal_is_extensible: Option<fn(&Object, &Vm) -> ThrowCompletionOr<bool>>,
    pub internal_prevent_extensions: Option<fn(&Object, &Vm) -> ThrowCompletionOr<bool>>,
    pub internal_get_own_property: Option<InternalGetOwnPropertyMethod>,
    /// For an exotic [[GetOwnProperty]] that can answer whether a numeric key is present without
    /// fetching its value. Other objects use [[GetOwnProperty]] itself.
    pub has_own_index: Option<fn(&Object, &PropertyKey) -> bool>,
    pub internal_define_own_property: Option<InternalDefineOwnProperty>,
    pub internal_has_property: Option<InternalPropertyKeyPredicate>,
    pub internal_get: Option<InternalGet>,
    pub internal_set: Option<InternalSet>,
    pub internal_delete: Option<InternalPropertyKeyPredicate>,
    pub internal_own_property_keys: Option<InternalOwnPropertyKeys>,
    /// [[Call]], which only function objects have.
    pub internal_call: Option<InternalCall>,
    /// [[Construct]], which only constructors have.
    pub internal_construct: Option<InternalConstruct>,
    pub has_constructor: fn(&Object) -> bool,
    pub is_strict_mode: fn(&Object) -> bool,
    /// Takes the VM since an ECMAScript function compiles its body the first time it is asked.
    pub get_stack_frame_info: fn(&Object, &Vm, &mut StackFrameInfo) -> ThrowCompletionOr<()>,
    /// FunctionObject::realm(), the [[Realm]] of a function that has one.
    pub function_realm: fn(&Object) -> Option<Gc<Realm>>,
    /// FunctionObject::name_for_call_stack(), which every class of function object defines.
    pub name_for_call_stack: fn(&Object) -> Utf16String,
    /// The virtual methods of NativeFunction, which only native functions have.
    pub native_function: Option<&'static NativeFunctionMethods>,
    /// Whether the absence of a property from objects of this object's shape may be cached, for objects that answer
    /// for a few names whatever their shape holds.
    pub is_cacheable_for_absence_of: fn(&Object, &Vm, &PropertyKey) -> bool,
    /// None when a property that an object of this class inherits may always be cached.
    pub is_cacheable_for_inherited_property: Option<fn(&Object) -> bool>,
    pub is_cacheable_across_realms: bool,
    /// None when the class always supports enumerating its own properties directly.
    pub eligible_for_own_property_enumeration_fast_path: Option<fn(&Object) -> bool>,
    /// The [[ErrorData]] internal slot, which Error objects have.
    pub error_data: fn(&Object) -> Option<&ErrorData>,
    /// Whether the objects of this class have internal slots other than [[Prototype]], [[Extensible]] and
    /// [[PrivateElements]], for a class whose fields do not tell: one whose fields only cache, or one with a slot that
    /// holds nothing. None leaves it to the fields, which Object::has_internal_slots() reads.
    pub has_internal_slots: Option<bool>,
    /// What Object::preserve_identity() runs, for the objects of an embedder that drops objects it can recreate.
    pub preserve_identity: Option<fn(&Object)>,
    /// An exotic own data property whose presence and value the object can answer together
    /// without running code. The empty value leaves the lookup to indexed storage and prototypes.
    pub get_own_index: Option<GetOwnIndex>,
    /// The first of the array indices in the range whose own property is the given object, or -1 if there is none, for
    /// objects with get_own_index that can tell without reading each property. The empty value if they cannot, or if
    /// they do not have all of the indices, as the prototypes may have the others.
    pub index_of_object: Option<IndexOfObject>,
}

impl ObjectMethods {
    /// Whether an object may have other properties than those of its shape and its elements, or let others see or change
    /// them in another way than an ordinary object.
    pub fn have_exotic_property_access(&self) -> bool {
        self.internal_get_prototype_of.is_some()
            || self.internal_get_own_property.is_some()
            || self.internal_define_own_property.is_some()
            || self.internal_has_property.is_some()
            || self.internal_get.is_some()
            || self.internal_set.is_some()
            || self.internal_delete.is_some()
            || self.internal_own_property_keys.is_some()
    }
}

/// [[GetPrototypeOf]].
pub type InternalGetPrototypeOf = fn(&Object, &Vm) -> ThrowCompletionOr<Option<Gc<Object>>>;

pub type InternalGetOwnPropertyMethod = fn(&Object, &Vm, &PropertyKey) -> ThrowCompletionOr<Option<PropertyDescriptor>>;

pub static ORDINARY_OBJECT_METHODS: ObjectMethods = ObjectMethods {
    initialize: |_, _, _| {},
    internal_get_prototype_of: None,
    internal_set_prototype_of: None,
    internal_is_extensible: None,
    internal_prevent_extensions: None,
    internal_get_own_property: None,
    has_own_index: None,
    internal_define_own_property: None,
    internal_has_property: None,
    internal_get: None,
    internal_set: None,
    internal_delete: None,
    internal_own_property_keys: None,
    internal_call: None,
    internal_construct: None,
    has_constructor: |_| false,
    is_strict_mode: |_| false,
    get_stack_frame_info: |_, _, _| Ok(()),
    function_realm: |_| None,
    name_for_call_stack: |_| unreachable!("FunctionObject::name_for_call_stack is pure virtual"),
    native_function: None,
    is_cacheable_for_absence_of: |object, _, _| object.is_cacheable_for_property_absence(),
    is_cacheable_for_inherited_property: None,
    is_cacheable_across_realms: true,
    eligible_for_own_property_enumeration_fast_path: None,
    error_data: error_data_of_error,
    has_internal_slots: None,
    preserve_identity: None,
    get_own_index: None,
    index_of_object: None,
};

/// The this value to call an accessor function with, for a Get or a Set whose receiver is receiver.
/// AD-HOC: Script must never see a global object, only its global this value, so only an accessor that the host
///         defined on a global object is called with one. See https://github.com/tc39/ecma262/issues/907.
#[inline(always)]
pub fn accessor_this_value(function: &FunctionObject, receiver: Value) -> Value {
    if !receiver.is_object() {
        return receiver;
    }
    let object = receiver.as_object();
    if !object.has_global_object_flag() || function.is_global_object_accessor() {
        return receiver;
    }
    global_this_value_of(object)
}

#[cold]
#[inline(never)]
fn global_this_value_of(global_object: Gc<Object>) -> Value {
    Value::from_object(global_object.shape().realm().global_environment().global_this_value())
}

define_cell!(Object, Object, methods: ORDINARY_OBJECT_METHODS);

// SAFETY: Visits the shape, the named properties the shape describes and the indexed properties, which are all the
// cells an object reaches.
unsafe impl Trace for Object {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // NB: Compiled code depends on the slots of global objects by their address, so they stay where they are.
        if self.has_flag(object_flag::IS_GLOBAL_OBJECT) {
            visitor.pin(self.as_gc());
        }
        self.shape.trace(visitor);
        let property_count = self.shape().property_count() as usize;
        let named_properties = self.named_properties.get();
        if property_count > 0 && !named_properties.is_null() {
            debug_assert!(property_count <= self.named_storage_capacity() as usize);
            // SAFETY: The storage holds at least one slot per property of the shape, and nothing writes it during
            // a collection.
            let values = unsafe { ak::slice_from_raw_parts(named_properties, property_count) };
            visitor.visit_values(values);
        }
        // NB: The pointers to the storage are visited as slots, so that a collection that moves the object or its
        //     storage cell keeps them pointing into it.
        if !named_properties.is_null() {
            if self.named_storage_is_inline() {
                visitor.visit_self_pointer(&self.named_properties);
            } else {
                // SAFETY: Out-of-line named storage is storage value_storage::allocate() returned.
                let storage = unsafe { value_storage::cell(named_properties) };
                visitor.visit_interior_pointer(&self.named_properties, storage);
            }
        }

        match self.indexed_storage_kind() {
            IndexedStorageKind::None => {}
            IndexedStorageKind::Dictionary => visitor.visit(self.indexed_dictionary()),
            _ => {
                // Shared buffers visit their own values once, even if several arrays use them.
                if self.indexed_storage_kind() != IndexedStorageKind::Shared {
                    self.visit_indexed_elements(self.indexed_packed_element_count(), visitor);
                }
                let indexed_elements = self.indexed_elements.get();
                if !indexed_elements.is_null() {
                    // SAFETY: Dense indexed storage is storage value_storage::allocate() returned.
                    let storage = unsafe { value_storage::cell(indexed_elements) };
                    visitor.visit_interior_pointer(&self.indexed_elements, storage);
                }
            }
        }
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: The shape is a member, and the barriers of the runtime, the interpreter and the JIT record the stores into
        //         the storage of the properties and the changes of storage.
        unsafe { EdgeStores::assume_recorded() }
    }
}

// NB: Everything an object owns is in GC memory (its property storage and its dictionary are cells), so the sweep frees
//     dead objects by their allocated bits alone, without reading them.
const _: () = assert!(!core::mem::needs_drop::<Object>());

/// Defines the class of an object type that extends `$parent` and overrides Cell::initialize() and the internal methods
/// in `methods`, as most built-in prototypes do. The type keeps its parent in a field named `base` and derefs to it.
macro_rules! define_object_class {
    ($type:ident, extends: [$parent:ident $(, $ancestor:ident)*], methods: { $($method:ident: $value:expr,)* ..$parent_methods:path }) => {
        const _: () = {
            static METHODS: $crate::runtime::object::ObjectMethods = $crate::runtime::object::ObjectMethods {
                $($method: $value,)*
                ..$parent_methods
            };
            define_cell!($type, Object, extends: [$parent $(, $ancestor)*], methods: METHODS);
        };

    };
}

pub(crate) use define_object_class;

/// Defines the type, the class and create() of the prototype object of a builtin class. The prototype of that object is
/// %Object.prototype%, or what the function returns. The type has initialize(), which defines its properties.
macro_rules! define_prototype {
    ($type:ident) => {
        define_prototype!($type, prototype: |_, realm| realm.object_prototype());
    };
    ($type:ident, prototype: $prototype:expr) => {
        #[repr(C)]
        #[derive(libgc_api::Trace)]
        pub struct $type {
            base: $crate::layout::object::Object,
        }

        const _: () = {
            use $crate::gc::class::{GcCell, define_cell};
            use $crate::interpreter::vm::Vm;
            use $crate::layout::cell::Gc;
            use $crate::layout::object::Object;
            use $crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS};
            use $crate::runtime::realm::Realm;

            $crate::runtime::object::define_object_class!(
                $type,
                extends: [Object],
                methods: {
                    initialize: $type::initialize,
                    ..ORDINARY_OBJECT_METHODS
                }
            );

            impl $type {
                pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<$type> {
                    let prototype: fn(&Vm, Gc<Realm>) -> Gc<Object> = $prototype;
                    realm.create_object(vm, |_| $type {
                        base: Object::new_with_prototype(
                            vm,
                            Self::CLASS,
                            realm,
                            Some(prototype(vm, realm)),
                            MayInterfereWithIndexedPropertyAccess::No,
                        ),
                    })
                }
            }
        };
    };
}

pub(crate) use define_prototype;

/// Makes the value of a property of a static property table, see StaticPropertyValue::Intrinsic.
pub type NativeIntrinsicAccessor = fn(&Vm, Gc<Realm>) -> Value;

/// The functions of an accessor property that the caller of a [[GetOwnProperty]] reads from the descriptor.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WantedAccessorParts {
    Both,
    Getter,
    Setter,
    Neither,
}

/// What Object::known_own_property() knows of an own property.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum KnownOwnProperty {
    /// Only [[GetOwnProperty]] can tell.
    Unknown,
    /// A data property with [[Writable]] true and [[Configurable]] false.
    WritableData,
    /// No property, or one with [[Configurable]] true.
    ConfigurableOrAbsent,
}

/// The attributes a property holding `value` gets: accessor properties have no [[Writable]] attribute, so that a shape
/// tells that its writable properties hold data (which JIT code relies on).
pub(crate) fn attributes_for(value: Value, mut attributes: PropertyAttributes) -> PropertyAttributes {
    if value.is_accessor() {
        attributes.set_writable(false);
    }
    attributes
}

/// Whether the value of a slot stands for a value that the first lookup of a property of a static property table makes.
#[inline]
fn is_static_placeholder(value: Value) -> bool {
    value.is_accessor() && value.as_accessor().is_static_placeholder()
}

/// Plain objects (exactly an Object, as create() and create_with_premade_shape() make them) come in size classes by how
/// many named property values they hold inline: the smallest one that fits the properties of their shape at creation,
/// so that most of them never need named property storage of their own.
pub const PLAIN_OBJECT_INLINE_CAPACITIES: [u8; 6] = [2, 4, 6, 8, 12, 16];

/// The inline capacity of plain objects created without properties. More would keep the properties many of them get
/// right away (like `this` in constructors) inline, but makes the cells of all of them larger.
pub const EMPTY_PLAIN_OBJECT_INLINE_CAPACITY: u8 = PLAIN_OBJECT_INLINE_CAPACITIES[0];

/// The most named property values that plain objects hold inline.
pub const MAX_PLAIN_OBJECT_INLINE_CAPACITY: u8 =
    PLAIN_OBJECT_INLINE_CAPACITIES[PLAIN_OBJECT_INLINE_CAPACITIES.len() - 1];

const PLAIN_OBJECT_SIZE_CLASS_CELL_SIZES: [u32; PLAIN_OBJECT_INLINE_CAPACITIES.len()] = {
    let mut cell_sizes = [0; PLAIN_OBJECT_INLINE_CAPACITIES.len()];
    let mut index = 0;
    while index < cell_sizes.len() {
        // NB: The inline named storage starts at the indexed elements word, which it shares.
        cell_sizes[index] = (core::mem::offset_of!(Object, indexed_elements)
            + PLAIN_OBJECT_INLINE_CAPACITIES[index] as usize * size_of::<Value>()) as u32;
        index += 1;
    }
    cell_sizes
};

/// The smallest size class that fits the named values. A larger shape
/// needs separate storage even at creation, so the smallest object cell
/// suffices. Reservations for later additions are limited to inline storage.
#[inline]
fn plain_object_size_class(property_count: u32) -> usize {
    PLAIN_OBJECT_INLINE_CAPACITIES
        .iter()
        .position(|&capacity| property_count <= u32::from(capacity))
        .unwrap_or(0)
}

/// The allocators of the plain object size classes, for JIT code that allocates plain objects itself.
pub fn plain_object_size_classes(heap: &Heap) -> &[SizeClassAllocator<Object>] {
    heap.size_classes(&PLAIN_OBJECT_SIZE_CLASS_CELL_SIZES)
}

/// Allocate plain objects of one small shape. The size class and copy
/// size are constants. Keep collection deferred until every object's
/// named storage points to its initialized values.
pub(crate) struct InlineObjectAllocator<'vm, const N: usize> {
    heap: &'vm Heap,
    shape: Gc<Shape>,
    allocator: SizeClassAllocator<Object>,
    defer_gc: DeferGc<'vm>,
}

impl<'vm, const N: usize> InlineObjectAllocator<'vm, N> {
    #[inline(always)]
    pub(crate) fn new(vm: &'vm Vm, shape: Gc<Shape>) -> Self {
        const { assert!(N > 0 && N <= MAX_PLAIN_OBJECT_INLINE_CAPACITY as usize) };
        assert_eq!(shape.property_count(), N as u32);
        debug_assert!(!shape.is_dictionary() && !shape.is_prototype_shape());
        let index = plain_object_size_class(N as u32);
        let heap = vm.heap();
        let allocator = plain_object_size_classes(heap)[index];
        assert_eq!(allocator.cell_size(), PLAIN_OBJECT_SIZE_CLASS_CELL_SIZES[index]);
        Self {
            heap,
            shape,
            allocator,
            defer_gc: DeferGc::new(vm),
        }
    }

    #[inline(always)]
    pub(crate) fn create(&self, values: [Value; N]) -> Gc<Object> {
        let object = Object::new_with_shape(Object::CLASS, self.shape, MayInterfereWithIndexedPropertyAccess::No);
        let index = plain_object_size_class(N as u32);
        object.inline_named_capacity.set(PLAIN_OBJECT_INLINE_CAPACITIES[index]);
        // The first slot of a plain object occupies the indexed elements word.
        object
            .indexed_elements
            .set(core::ptr::without_provenance_mut(values[0].to_raw() as usize));
        let cell = self.heap.allocate_with_initial_values(
            &self.defer_gc,
            self.allocator,
            object,
            &values[1..],
            Value::UNDEFINED,
        );
        cell.named_properties.set(cell.indexed_elements.as_ptr().cast());
        cell
    }
}

const SPARSE_ARRAY_HOLE_THRESHOLD: u32 = 200;

/// Holey elements whose storage grows stay holey while at least one in this many of them is filled. At that density,
/// their storage takes about twice as much memory as a dictionary of the filled elements would.
const SPARSE_ARRAY_DENSITY_RATIO: usize = 8;

/// Whether elements with `filled` of their `length` indices filled are dense enough for holey storage: three quarters.
fn are_dense_enough(filled: usize, length: usize) -> bool {
    filled >= length - length / 4
}

/// Moves the object that `build` returns into the heap, as Heap::allocate() does, and finishes what its constructor
/// could not do before it had an address: its named properties start out in its inline storage.
pub fn allocate_object<T: GcCell + Extends<Object>>(vm: &Vm, build: impl FnOnce(&DeferGc<'_>) -> T) -> Gc<T> {
    set_up_named_storage(vm.heap().allocate(build))
}

/// allocate_object() for an object whose class was derived at run time, from that class's allocator.
pub fn allocate_object_in<T: GcCell + Extends<Object>>(
    vm: &Vm,
    allocator: RuntimeClassAllocator,
    build: impl FnOnce(&DeferGc<'_>) -> T,
) -> Gc<T> {
    set_up_named_storage(vm.heap().allocate_in(allocator, build))
}

/// allocate_object_in() with Heap::allocate_in_allocator_of_subclass().
///
/// # Safety
///
/// As for Heap::allocate_in_allocator_of_subclass().
pub unsafe fn allocate_object_in_allocator_of_subclass<T: GcCell + Extends<Object>>(
    vm: &Vm,
    allocator: RuntimeClassAllocator,
    build: impl FnOnce(&DeferGc<'_>) -> T,
) -> Gc<T> {
    // SAFETY: The caller guarantees what the heap requires of the allocator.
    set_up_named_storage(unsafe { vm.heap().allocate_in_allocator_of_subclass(allocator, build) })
}

/// Check eight named slots at a time. Function placeholders also have the accessor tag.
fn contains_accessor(mut values: &[Value]) -> bool {
    use wide::u64x8;

    while let Some((chunk, rest)) = values.split_first_chunk::<8>() {
        let tags = u64x8::from_array(chunk.map(Value::tag));
        if tags.simd_eq(libjs_abi::value::ACCESSOR_TAG).any() {
            return true;
        }
        values = rest;
    }
    values.iter().any(|value| value.is_accessor())
}

/// The elements of an object that is being built, in fresh or shared storage. Collections must stay deferred
/// until the object is in the heap.
pub(crate) struct NewElements {
    values: *mut Value,
    count: u32,
    kind: IndexedStorageKind,
}

impl NewElements {
    pub(super) const EMPTY: Self = Self {
        values: core::ptr::null_mut(),
        count: 0,
        kind: IndexedStorageKind::None,
    };

    pub(super) fn shared(_defer_gc: &DeferGc<'_>, keys: &value_storage::SharedValues) -> Self {
        let values = keys.values();
        if values.is_empty() {
            return Self::EMPTY;
        }
        Self {
            values: values.as_ptr().cast_mut(),
            count: values.len() as u32,
            kind: IndexedStorageKind::Shared,
        }
    }

    /// The values of `parts`, one part after the other, none of which is a hole.
    #[inline(always)]
    pub(crate) fn packed(vm: &Vm, defer_gc: &DeferGc<'_>, parts: &[&[Value]]) -> Self {
        if let [values] = parts
            && !values.is_empty()
        {
            debug_assert!(!values.contains(&Value::EMPTY));
            let count = u32::try_from(values.len()).expect("an array-like size fits in u32");
            return Self {
                values: value_storage::allocate_with_values(vm.heap(), count, values, Value::EMPTY),
                count,
                kind: IndexedStorageKind::Packed,
            };
        }
        Self::packed_with_prefix(vm, defer_gc, 0, parts)
    }

    /// Like packed(), with room before the parts for the caller to fill before publishing the array.
    #[inline(always)]
    pub(crate) fn packed_with_prefix(vm: &Vm, defer_gc: &DeferGc<'_>, prefix: usize, parts: &[&[Value]]) -> Self {
        debug_assert!(parts.iter().all(|part| !part.contains(&Value::EMPTY)));
        let elements = Self::allocate(
            vm,
            defer_gc,
            prefix + parts.iter().map(|part| part.len()).sum::<usize>(),
        );
        if elements.count == 0 {
            return elements;
        }
        let mut end = elements.values.wrapping_add(prefix);
        for part in parts {
            // SAFETY: The new storage has room for all parts and is separate from them.
            unsafe {
                core::ptr::copy_nonoverlapping(part.as_ptr(), end, part.len());
                end = end.add(part.len());
            }
        }
        elements
    }

    /// For new, unshared storage before set_elements_before_allocation() takes it.
    #[inline]
    pub(crate) fn values_mut<'a>(&'a mut self, _defer_gc: &'a DeferGc<'_>) -> &'a mut [Value] {
        assert!(self.kind != IndexedStorageKind::Shared);
        // SAFETY: The storage is initialized to empty values and remains live while collection is deferred.
        unsafe { ak::slice_from_raw_parts_mut(self.values, self.count as usize) }
    }

    /// Fill the storage of a new array and report whether it contains any holes.
    #[inline]
    pub(crate) fn dense_with(
        vm: &Vm,
        defer_gc: &DeferGc<'_>,
        count: usize,
        fill: impl FnOnce(&mut [Value]) -> IndexedStorageKind,
    ) -> Self {
        let mut elements = Self::allocate(vm, defer_gc, count);
        if count == 0 {
            return elements;
        }
        let slots = elements.values_mut(defer_gc);
        let kind = fill(slots);
        assert!(matches!(kind, IndexedStorageKind::Packed | IndexedStorageKind::Holey));
        debug_assert!(kind == IndexedStorageKind::Holey || !slots.contains(&Value::EMPTY));
        elements.kind = kind;
        elements
    }

    /// One string per code unit. The caller has either requested code units
    /// or ruled out surrogate pairs. Load the Latin-1 table once per array.
    pub(crate) fn from_code_units(vm: &Vm, defer_gc: &DeferGc<'_>, view: Utf16View<'_>) -> Self {
        match view {
            Utf16View::Ascii(bytes) | Utf16View::Latin1(bytes) => {
                let characters = vm.single_latin1_character_strings();
                Self::from_values(
                    vm,
                    defer_gc,
                    bytes
                        .iter()
                        .map(|&byte| Value::from_string(characters[usize::from(byte)])),
                )
            }
            Utf16View::Utf16(units) => Self::from_values(
                vm,
                defer_gc,
                units
                    .iter()
                    .map(|&unit| Value::from_string(PrimitiveString::create_from_code_unit(vm, unit))),
            ),
        }
    }

    /// The values of an iterator that runs no code, where the empty value is a hole.
    #[inline]
    pub(crate) fn from_values(vm: &Vm, defer_gc: &DeferGc<'_>, values: impl ExactSizeIterator<Item = Value>) -> Self {
        Self::dense_with(vm, defer_gc, values.len(), |slots| {
            let mut kind = IndexedStorageKind::Packed;
            for (slot, value) in slots.iter_mut().zip(values) {
                if value.is_empty() {
                    kind = IndexedStorageKind::Holey;
                }
                *slot = value;
            }
            kind
        })
    }

    /// Allocate space for a packed array. Fill all slots before publishing it.
    pub(super) fn allocate(vm: &Vm, _defer_gc: &DeferGc<'_>, count: usize) -> Self {
        let count = u32::try_from(count).expect("an array-like size fits in u32");
        if count == 0 {
            return Self::EMPTY;
        }
        Self {
            values: value_storage::allocate(vm.heap(), count, Value::EMPTY),
            count,
            kind: IndexedStorageKind::Packed,
        }
    }
}

#[inline(always)]
pub(crate) fn set_up_named_storage<T: GcCell + Extends<Object>>(cell: Gc<T>) -> Gc<T> {
    let object = cell.upcast::<Object>();
    debug_assert!(object.named_properties.get().is_null());
    object.named_properties.set(object.inline_named_storage_pointer());
    let property_count = object.shape().property_count();
    if property_count > 0 {
        object.ensure_named_storage_capacity(property_count);
    }
    cell
}

impl Object {
    // The constructors of Object, which build the data of an object of `class` for allocate_object().

    pub fn new_with_shape(
        class: &'static Class,
        shape: Gc<Shape>,
        may_interfere_with_indexed_property_access: MayInterfereWithIndexedPropertyAccess,
    ) -> Object {
        assert!(class.is_subclass_of(Self::CLASS));
        // SAFETY: The class extends Object, checked above.
        unsafe { Self::new_with_shape_of_object_class(class, shape, may_interfere_with_indexed_property_access) }
    }

    /// new_with_shape() for a caller that knows that `class` extends Object, which new_with_shape() checks by walking
    /// the chain of the class's parents.
    ///
    /// # Safety
    ///
    /// `class` must extend Object.
    pub unsafe fn new_with_shape_of_object_class(
        class: &'static Class,
        shape: Gc<Shape>,
        may_interfere_with_indexed_property_access: MayInterfereWithIndexedPropertyAccess,
    ) -> Object {
        debug_assert!(class.is_subclass_of(Self::CLASS));
        let object = Object {
            shape: Member::new(shape),
            indexed_array_like_size: Cell::new(0),
            identity_hash_state: Cell::new(0),
            state: Cell::new(CellState::Live),
            kind: CellKind::Object,
            indexed_storage_kind: Cell::new(IndexedStorageKind::None),
            flags: Cell::new(object_flag::IS_EXTENSIBLE),
            inline_named_capacity: Cell::new(0),
            class_bits: Cell::new(0),
            named_properties: Cell::new(core::ptr::null_mut()),
            indexed_elements: Cell::new(core::ptr::null_mut()),
            inline_named_storage: [],
        };
        if may_interfere_with_indexed_property_access == MayInterfereWithIndexedPropertyAccess::Yes {
            object.set_may_interfere_with_indexed_property_access();
        }
        object
    }

    pub fn new_global_object(
        vm: &Vm,
        class: &'static Class,
        realm: Gc<Realm>,
        may_interfere_with_indexed_property_access: MayInterfereWithIndexedPropertyAccess,
    ) -> Object {
        // This is the global object
        let object = Self::new_with_shape(
            class,
            Shape::create(vm, realm),
            may_interfere_with_indexed_property_access,
        );
        object.set_global_object_flag();
        object
    }

    pub fn new_without_prototype(
        vm: &Vm,
        class: &'static Class,
        realm: Gc<Realm>,
        may_interfere_with_indexed_property_access: MayInterfereWithIndexedPropertyAccess,
    ) -> Object {
        Self::new_with_shape(
            class,
            Shape::create(vm, realm),
            may_interfere_with_indexed_property_access,
        )
    }

    pub fn new_with_prototype(
        vm: &Vm,
        class: &'static Class,
        realm: Gc<Realm>,
        prototype: Option<Gc<Object>>,
        may_interfere_with_indexed_property_access: MayInterfereWithIndexedPropertyAccess,
    ) -> Object {
        Self::new_with_shape(
            class,
            Self::shape_for_new_object_with_prototype(vm, realm, prototype),
            may_interfere_with_indexed_property_access,
        )
    }

    /// The shape that new_with_prototype() gives an object: the empty object shape of `realm`, or the shape that the
    /// prototype transition from it to `prototype` leads to.
    pub fn shape_for_new_object_with_prototype(vm: &Vm, realm: Gc<Realm>, prototype: Option<Gc<Object>>) -> Gc<Shape> {
        let shape = realm.empty_object_shape();
        if prototype.is_some() && shape.prototype() != prototype {
            return shape.create_prototype_transition(vm, prototype);
        }
        shape
    }

    // 10.1.12 OrdinaryObjectCreate ( proto [ , additionalInternalSlotsList ] ), https://tc39.es/ecma262/#sec-ordinaryobjectcreate
    pub fn create(vm: &Vm, realm: Gc<Realm>, prototype: Option<Gc<Object>>) -> Gc<Object> {
        let shape = match prototype {
            None => realm.empty_object_shape(),
            Some(prototype) if prototype == realm.object_prototype() => realm.new_object_shape(),
            Some(prototype) => realm
                .empty_object_shape()
                .create_prototype_transition(vm, Some(prototype)),
        };
        let object = Self::new_with_shape(Self::CLASS, shape, MayInterfereWithIndexedPropertyAccess::No);
        Self::allocate_plain_object(vm, object, 0)
    }

    pub fn create_prototype(vm: &Vm, realm: Gc<Realm>, prototype: Option<Gc<Object>>) -> Gc<Object> {
        let shape = Shape::create(vm, realm);
        if let Some(prototype) = prototype {
            shape.set_prototype_without_transition(vm, prototype);
        }
        Self::create_in_size_class(vm, shape, 0)
    }

    pub fn create_with_premade_shape(vm: &Vm, shape: Gc<Shape>) -> Gc<Object> {
        let property_count = shape.property_count();
        // OPTIMIZATION: Objects with up to two properties, the most common ones, are in the first size class.
        if property_count <= u32::from(EMPTY_PLAIN_OBJECT_INLINE_CAPACITY) {
            let object = Self::new_with_shape(Self::CLASS, shape, MayInterfereWithIndexedPropertyAccess::No);
            return Self::allocate_plain_object(vm, object, 0);
        }
        Self::create_in_size_class(vm, shape, property_count)
    }

    /// Fill a fresh object's named properties in slot order with a single
    /// write barrier. Keep the new storage private and stationary throughout.
    #[inline(always)]
    pub(super) fn create_with_named_values(
        vm: &Vm,
        _defer_gc: &DeferGc<'_>,
        shape: Gc<Shape>,
        mut make_value: impl FnMut(usize) -> Option<Value>,
    ) -> Option<Gc<Self>> {
        let object = Self::create_with_premade_shape(vm, shape);
        let count = shape.property_count();
        if count != 0 {
            assert!(count <= object.named_storage_capacity());
            debug_assert!((0..count).all(|offset| !shape.is_slot_watched(offset)));
            let storage = object.named_properties.get();
            // SAFETY: The object just acquired these slots. No other code can
            // access them during initialization and collection is deferred.
            let slots = unsafe { ak::slice_from_raw_parts_mut(storage, count as usize) };
            for (offset, slot) in slots.iter_mut().enumerate() {
                *slot = make_value(offset)?;
            }
            // SAFETY: These are the slots initialized above.
            unsafe { value_storage::remember_range(storage, count as usize) };
        }
        Some(object)
    }

    /// OrdinaryObjectCreate(prototype) for the `this` of a construction of the function with `shared_data`, with
    /// room for the properties earlier constructions gave their objects (see
    /// SharedFunctionInstanceData::construct_reserve()).
    pub fn create_for_construct(
        vm: &Vm,
        realm: Gc<Realm>,
        prototype: Gc<Object>,
        shared_data: Gc<SharedFunctionInstanceData>,
    ) -> Gc<Object> {
        let mut shape = realm.empty_object_shape();
        if shape.prototype() != Some(prototype) {
            shape = shape.create_prototype_transition(vm, Some(prototype));
        }
        let reserve = shared_data.construct_reserve(shape);
        Self::create_in_size_class(vm, shape, reserve)
    }

    /// OrdinaryCreateFromConstructor(constructor, "%Object.prototype%") for the `this` of a construction of the
    /// function with `shared_data` and `constructor` as the new target, in the current realm (see
    /// create_for_construct()).
    pub fn create_from_constructor_for_construct(
        vm: &Vm,
        constructor: Gc<FunctionObject>,
        shared_data: Gc<SharedFunctionInstanceData>,
    ) -> ThrowCompletionOr<Gc<Object>> {
        let realm = vm.current_realm().expect("a construction runs in a realm");
        let constructor_object = function_object_as_object(constructor);
        // OPTIMIZATION: The shape a construct with the constructor gave its object before, while the constructor's
        //               "prototype" still holds its prototype. Reading the own data property has no side effects.
        let cache = vm.construct_shape_cache();
        if let Some(shape) = cache.get(constructor_object, realm) {
            let reserve = shared_data.construct_reserve(shape);
            return Ok(Self::create_in_size_class(vm, shape, reserve));
        }
        let prototype = get_prototype_from_constructor(
            vm,
            constructor,
            crate::runtime::intrinsics::Intrinsics::object_prototype,
        )?;
        let object = Self::create_for_construct(vm, realm, prototype, shared_data);
        if as_ecmascript_function_object(constructor).is_some()
            && let Some(metadata) = constructor_object.shape().lookup(&NAMES.prototype)
            && let value = constructor_object.get_direct(metadata.offset)
            && value.is_object()
            && value.as_object() == prototype
        {
            cache.set(constructor_object, metadata.offset, object.shape());
        }
        Ok(object)
    }

    /// Like create_with_premade_shape(), in the size class for at least `reserve` properties, for properties that will
    /// be added right away.
    pub fn create_with_premade_shape_and_reserve(vm: &Vm, shape: Gc<Shape>, reserve: u32) -> Gc<Object> {
        Self::create_in_size_class(vm, shape, shape.property_count().max(reserve))
    }

    /// A plain object of the shape that gets indexed elements right away.
    /// OPTIMIZATION: Its inline storage starts after the word that holds the elements, so that the first element does
    ///               not have to move the properties out of the cell.
    pub fn create_with_premade_shape_for_indexed_elements(vm: &Vm, shape: Gc<Shape>) -> Gc<Object> {
        let property_count = shape.property_count();
        let size_class = plain_object_size_class(property_count.saturating_add(1));
        let object = Self::new_with_shape(Self::CLASS, shape, MayInterfereWithIndexedPropertyAccess::No);
        object
            .inline_named_capacity
            .set(PLAIN_OBJECT_INLINE_CAPACITIES[size_class] - 1);
        let size_class_allocator = plain_object_size_classes(vm.heap())[size_class];
        let cell = vm
            .heap()
            .allocate_with_size_class(size_class_allocator, object, Value::UNDEFINED);
        cell.named_properties.set(cell.inline_named_storage_pointer());
        if property_count > 0 {
            cell.ensure_named_storage_capacity(property_count);
        }
        cell
    }

    /// A plain object of the shape, in the size class for that many properties.
    fn create_in_size_class(vm: &Vm, shape: Gc<Shape>, property_count: u32) -> Gc<Object> {
        debug_assert!(
            property_count <= u32::from(MAX_PLAIN_OBJECT_INLINE_CAPACITY) || property_count == shape.property_count()
        );
        let object = Self::new_with_shape(Self::CLASS, shape, MayInterfereWithIndexedPropertyAccess::No);
        Self::allocate_plain_object(vm, object, plain_object_size_class(property_count))
    }

    #[inline(always)]
    fn allocate_plain_object(vm: &Vm, object: Object, size_class: usize) -> Gc<Object> {
        object
            .inline_named_capacity
            .set(PLAIN_OBJECT_INLINE_CAPACITIES[size_class]);
        // OPTIMIZATION: Most plain objects never get indexed properties, so their inline storage starts at the word
        // that would hold the indexed elements.
        object
            .indexed_elements
            .set(core::ptr::without_provenance_mut(Value::UNDEFINED.to_raw() as usize));
        let size_class_allocator = plain_object_size_classes(vm.heap())[size_class];
        let cell = vm
            .heap()
            .allocate_with_size_class(size_class_allocator, object, Value::UNDEFINED);
        debug_assert!(cell.named_properties.get().is_null());
        cell.named_properties.set(cell.indexed_elements.as_ptr().cast());
        let property_count = cell.shape().property_count();
        if property_count > 0 {
            cell.ensure_named_storage_capacity(property_count);
        }
        cell
    }

    pub(crate) fn as_gc(&self) -> Gc<Object> {
        Gc::from_ref(self)
    }

    pub fn class(&self) -> &'static Class {
        // SAFETY: Objects live in the heap.
        unsafe { class_at(core::ptr::from_ref(self).cast()) }
    }

    fn methods(&self) -> &'static ObjectMethods {
        self.class()
            .object_methods
            .expect("an object class has internal methods")
    }

    pub fn unsafe_set_shape(&self, shape: Gc<Shape>) {
        self.shape.set(shape);
        self.ensure_named_storage_capacity(shape.property_count());
    }

    pub fn invalidate_property_lookup_caches(&self, vm: &Vm) {
        self.shape.set(self.shape().create_dictionary_transition(vm));
    }

    fn dictionary_shape_to_change_in_place(&self, vm: &Vm) -> Gc<Shape> {
        if self.shape().dictionary_generation() == u32::MAX {
            self.invalidate_property_lookup_caches(vm);
        }
        self.shape()
    }

    // 7.2 Testing and Comparison Operations, https://tc39.es/ecma262/#sec-testing-and-comparison-operations

    // 7.2.5 IsExtensible ( O ), https://tc39.es/ecma262/#sec-isextensible-o
    pub fn is_extensible(&self, vm: &Vm) -> ThrowCompletionOr<bool> {
        // 1. Return ? O.[[IsExtensible]]().
        self.internal_is_extensible(vm)
    }

    // 7.3 Operations on Objects, https://tc39.es/ecma262/#sec-operations-on-objects

    // 7.3.2 Get ( O, P ), https://tc39.es/ecma262/#sec-get-o-p
    pub fn get(&self, vm: &Vm, property_key: &PropertyKey) -> ThrowCompletionOr<Value> {
        // 1. Return ? O.[[Get]](P, O).
        self.internal_get(
            vm,
            property_key,
            Value::from_object(self.as_gc()),
            None,
            PropertyLookupPhase::OwnProperty,
        )
    }

    /// The first of the array indices in the range whose own property is `value`, or -1 if there is none, for an object
    /// that can tell without reading each property (see ObjectMethods::index_of_object).
    pub fn index_of_object_without_reading(&self, value: Gc<Object>, indices: Range<u32>) -> Option<Value> {
        let index = (self.methods().index_of_object?)(self, value, indices);
        (!index.is_empty()).then_some(index)
    }

    /// HasProperty(O, P) followed by Get(O, P) if present, distinguishing an absent property from
    /// one whose value is undefined. An ordinary data property only needs one lookup for both.
    #[inline]
    pub(super) fn get_if_present(&self, vm: &Vm, property_key: &PropertyKey) -> ThrowCompletionOr<Option<Value>> {
        // A proxy, a string object or a typed array needs its own internal methods for indices.
        // Go straight to those methods without looking for an ordinary property in storage first.
        // NB: The walk of the storage asks a host object that can combine them for its own index.
        if property_key.is_number()
            && self.may_interfere_with_indexed_property_access()
            && self.methods().get_own_index.is_none()
        {
            return self.get_with_presence_check(vm, property_key, self);
        }
        self.get_if_present_in_storage(vm, property_key)
    }

    #[inline]
    fn get_with_presence_check(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        receiver: &Object,
    ) -> ThrowCompletionOr<Option<Value>> {
        if !self.has_property(vm, property_key)? {
            return Ok(None);
        }
        // A trap may have changed the receiver or its prototype chain. Start Get at O again.
        receiver.get(vm, property_key).map(Some)
    }

    fn get_if_present_in_storage(&self, vm: &Vm, property_key: &PropertyKey) -> ThrowCompletionOr<Option<Value>> {
        let mut object = self.as_gc();
        loop {
            let property = if property_key.is_number()
                && !object.may_interfere_with_indexed_property_access()
                && !object.has_unimplemented_properties()
            {
                object.indexed_get(property_key.as_number())
            } else if !property_key.is_number() && object.has_ordinary_lookups_for(property_key) {
                object.storage_get(vm, property_key)
            } else if property_key.is_number()
                && let Some(get_own_index) = object.methods().get_own_index
            {
                let value = get_own_index(&object, property_key.as_number())?;
                if !value.is_empty() {
                    return Ok(Some(value));
                }
                object.indexed_get(property_key.as_number())
            } else {
                return object.get_with_presence_check(vm, property_key, self);
            };
            if let Some(property) = property {
                if property.value.is_accessor() {
                    return self.get(vm, property_key).map(Some);
                }
                return Ok(Some(property.value));
            }
            let Some(parent) = object.prototype() else {
                return Ok(None);
            };
            object = parent;
        }
    }

    /// Whether [[HasProperty]], [[Get]], [[GetPrototypeOf]] and [[GetOwnProperty]] of this object are the ordinary ones
    /// for `property_key`, so that its storage tells whether it has the property and what reading it gives, as
    /// get_if_present_in_storage() tests before it reads the storage.
    #[inline(always)]
    pub(crate) fn has_ordinary_lookups_for(&self, property_key: &PropertyKey) -> bool {
        let methods = self.methods();
        if core::ptr::eq(methods, &raw const ORDINARY_OBJECT_METHODS) {
            return !self.has_unimplemented_properties();
        }
        methods.internal_has_property.is_none()
            && methods.internal_get.is_none()
            && self.has_ordinary_get_prototype_of()
            && self.has_ordinary_get_own_property_for(property_key)
    }

    /// The value in a named slot if reading it needs no getter or lazy initialization.
    #[inline]
    pub(crate) fn own_data_property_at(&self, offset: u32) -> Option<Value> {
        let value = self.get_direct(offset);
        // NB: The slot of a property that waits for its value holds a placeholder, which is an accessor.
        (!value.is_accessor()).then_some(value)
    }

    // 7.3.2 Get ( O, P ), https://tc39.es/ecma262/#sec-get-o-p
    pub fn get_with_cache(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        cache: &PropertyLookupCache,
    ) -> ThrowCompletionOr<Value> {
        // 1. Return ? O.[[Get]](P, O).
        let object = self.as_gc();
        get_with_property_lookup_cache::<CallAccessors>(
            vm,
            object,
            property_key,
            Value::from_object(object),
            Some((cache, 0)),
            true,
        )
    }

    /// Get a property through the VM's shared cache of lookups by shape and name.
    pub fn get_with_keyed_cache(&self, vm: &Vm, property_key: &PropertyKey) -> ThrowCompletionOr<Value> {
        let object = self.as_gc();
        get_by_value_with_keyed_cache(vm, object, Value::from_object(object), property_key)
    }

    // NOTE: 7.3.3 GetV ( V, P ) is implemented as Value::get().

    // 7.3.4 Set ( O, P, V, Throw ), https://tc39.es/ecma262/#sec-set-o-p-v-throw
    pub fn set(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        value: Value,
        throw_exceptions: ShouldThrowExceptions,
    ) -> ThrowCompletionOr<()> {
        assert!(!value.is_empty());

        // 1. Let success be ? O.[[Set]](P, V, O).
        let success = self.internal_set(
            vm,
            property_key,
            value,
            Value::from_object(self.as_gc()),
            None,
            PropertyLookupPhase::OwnProperty,
        )?;

        // 2. If success is false and Throw is true, throw a TypeError exception.
        if !success.succeeded() && throw_exceptions == ShouldThrowExceptions::Yes {
            // NB: Reporting the error must not invoke a proxy's getOwnPropertyDescriptor trap.
            if property_key.is_string()
                && self.has_ordinary_named_property_lookup_and_set()
                && let Some(metadata) = self.shape().lookup(property_key)
                && !metadata.attributes.is_writable()
                && !self.get_direct(metadata.offset).is_accessor()
            {
                return vm.throw_completion(
                    ErrorKind::TypeError,
                    ErrorType::DescWriteNonWritable,
                    &[property_key.as_string()],
                );
            }
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::ObjectSetReturnedFalse, &[]);
        }

        // 3. Return unused.
        Ok(())
    }

    pub fn set_with_cache(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        value: Value,
        cache: &PropertyLookupCache,
    ) -> ThrowCompletionOr<()> {
        let mut strict = Strict::No;
        if let Some(context) = vm.running_execution_context_if_any()
            && let Some(function) = context.function.get()
            && function_object_as_object(function).is_strict_mode()
        {
            strict = Strict::Yes;
        }
        let this_value = Value::from_object(self.as_gc());
        put_by_property_key(
            vm,
            this_value,
            this_value,
            value,
            || None,
            property_key,
            PutKind::Normal,
            strict,
            Some(cache),
            0,
        )
    }

    // 7.3.5 CreateDataProperty ( O, P, V ), https://tc39.es/ecma262/#sec-createdataproperty
    pub fn create_data_property(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        value: Value,
        new_property_offset: Option<&mut Option<u32>>,
        precomputed_get_own_property: Option<&Option<PropertyDescriptor>>,
    ) -> ThrowCompletionOr<bool> {
        // 1. Let newDesc be the PropertyDescriptor { [[Value]]: V, [[Writable]]: true, [[Enumerable]]: true, [[Configurable]]: true }.
        let mut new_descriptor = PropertyDescriptor {
            value: Some(value),
            writable: Some(true),
            enumerable: Some(true),
            configurable: Some(true),
            ..Default::default()
        };

        // 2. Return ? O.[[DefineOwnProperty]](P, newDesc).
        let result =
            self.internal_define_own_property(vm, property_key, &mut new_descriptor, precomputed_get_own_property);
        if let Some(new_property_offset) = new_property_offset
            && let Some(property_offset) = new_descriptor.property_offset
        {
            *new_property_offset = Some(property_offset);
        }
        result
    }

    // 7.3.6 CreateMethodProperty ( O, P, V ), https://tc39.es/ecma262/#sec-createmethodproperty

    // 7.3.7 CreateDataPropertyOrThrow ( O, P, V ), https://tc39.es/ecma262/#sec-createdatapropertyorthrow
    pub fn create_data_property_or_throw(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        value: Value,
    ) -> ThrowCompletionOr<bool> {
        assert!(!value.is_empty());

        // 1. Let success be ? CreateDataProperty(O, P, V).
        let success = self.create_data_property(vm, property_key, value, None, None)?;

        // 2. If success is false, throw a TypeError exception.
        if !success {
            // FIXME: Improve/contextualize error message
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::ObjectDefineOwnPropertyReturnedFalse,
                &[],
            );
        }

        // 3. Return success.
        Ok(success)
    }

    // 7.3.8 CreateNonEnumerableDataPropertyOrThrow ( O, P, V ), https://tc39.es/ecma262/#sec-createnonenumerabledatapropertyorthrow
    pub fn create_non_enumerable_data_property_or_throw(&self, vm: &Vm, property_key: &PropertyKey, value: Value) {
        assert!(!value.is_empty());

        // 1. Assert: O is an ordinary, extensible object with no non-configurable properties.

        // 2. Let newDesc be the PropertyDescriptor { [[Value]]: V, [[Writable]]: true, [[Enumerable]]: false, [[Configurable]]: true }.
        let mut new_description = PropertyDescriptor {
            value: Some(value),
            writable: Some(true),
            enumerable: Some(false),
            configurable: Some(true),
            ..Default::default()
        };

        // 3. Perform ! DefinePropertyOrThrow(O, P, newDesc).
        self.define_property_or_throw(vm, property_key, &mut new_description)
            .must();

        // 4. Return unused.
    }

    // 7.3.9 DefinePropertyOrThrow ( O, P, desc ), https://tc39.es/ecma262/#sec-definepropertyorthrow
    pub fn define_property_or_throw(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        property_descriptor: &mut PropertyDescriptor,
    ) -> ThrowCompletionOr<()> {
        // 1. Let success be ? O.[[DefineOwnProperty]](P, desc).
        let success = self.internal_define_own_property(vm, property_key, property_descriptor, None)?;

        // 2. If success is false, throw a TypeError exception.
        if !success {
            // FIXME: Improve/contextualize error message
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::ObjectDefineOwnPropertyReturnedFalse,
                &[],
            );
        }

        // 3. Return unused.
        Ok(())
    }

    // 7.3.10 DeletePropertyOrThrow ( O, P ), https://tc39.es/ecma262/#sec-deletepropertyorthrow
    pub fn delete_property_or_throw(&self, vm: &Vm, property_key: &PropertyKey) -> ThrowCompletionOr<()> {
        // 1. Let success be ? O.[[Delete]](P).
        let success = self.internal_delete(vm, property_key)?;

        // 2. If success is false, throw a TypeError exception.
        if !success {
            // FIXME: Improve/contextualize error message
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::ObjectDeleteReturnedFalse, &[]);
        }

        // 3. Return unused.
        Ok(())
    }

    // 7.3.12 HasProperty ( O, P ), https://tc39.es/ecma262/#sec-hasproperty
    pub fn has_property(&self, vm: &Vm, property_key: &PropertyKey) -> ThrowCompletionOr<bool> {
        // 1. Return ? O.[[HasProperty]](P).
        self.internal_has_property(vm, property_key)
    }

    /// Whether this object has internal slots other than [[Prototype]], [[Extensible]] and [[PrivateElements]]. Its
    /// class keeps the internal slots of its objects in fields of its own, so a class the size of Object has none,
    /// unless its internal methods say otherwise, or its shape holds a [[ParameterMap]].
    pub fn has_internal_slots(&self) -> bool {
        self.methods().has_internal_slots.unwrap_or_else(|| {
            self.class().type_info.cell_size != Self::CLASS.type_info.cell_size || self.has_parameter_map()
        })
    }

    /// Whether [[GetPrototypeOf]] and [[Get]] of this object are the ordinary ones, and [[GetOwnProperty]] is the
    /// ordinary one for properties named by symbols and by strings that are not array indices, so that its storage and
    /// its prototype alone decide what looking those properties up finds.
    pub fn has_ordinary_named_property_lookup(&self) -> bool {
        if self.has_unimplemented_properties() {
            return false;
        }
        let methods = self.methods();
        // NB: ECMAScript function objects only answer lazily created "length", "name" and "prototype" properties
        //     themselves, and arrays (the objects with a magical length) only "length".
        (methods.internal_get_own_property.is_none()
            || self.is_ecmascript_function_object()
            || self.has_magical_length_property())
            && methods.internal_get.is_none()
            && methods.internal_get_prototype_of.is_none()
    }

    /// Whether this object has ordinary named property lookup, and an ordinary [[Set]].
    pub fn has_ordinary_named_property_lookup_and_set(&self) -> bool {
        self.has_ordinary_named_property_lookup() && self.methods().internal_set.is_none()
    }

    /// Whether [[OwnPropertyKeys]] lists the indices, an array's length if present, and the keys of the shape.
    pub fn has_ordinary_own_property_keys(&self) -> bool {
        self.methods().internal_own_property_keys.is_none()
    }

    /// Whether own keys and their descriptors can be read from indexed storage and the shape.
    fn has_ordinary_own_properties(&self) -> bool {
        self.own_properties_are_in_storage(self.methods())
    }

    fn own_properties_are_in_storage(&self, methods: &ObjectMethods) -> bool {
        !self.has_unimplemented_properties()
            && methods.internal_own_property_keys.is_none()
            && methods.internal_get_own_property.is_none()
    }

    /// Whether all the own keys of this object are in its shape.
    pub fn own_property_keys_are_those_of_its_shape(&self) -> bool {
        self.indexed_storage_kind() == IndexedStorageKind::None && self.has_ordinary_own_properties()
    }

    /// Typed arrays have a dense range of own indices and ordinary named keys. Leave shared buffers
    /// to the builtin since the helper's reads must not observe another thread growing the buffer.
    pub(crate) fn typed_array_for_enumeration(&self) -> Option<&TypedArrayBase> {
        if !self.is_typed_array()
            || !core::ptr::eq(self.methods(), &raw const TYPED_ARRAY_BASE_METHODS)
            || self.has_unimplemented_properties()
        {
            return None;
        }
        let view: &TypedArrayBase = cast_ref(self);
        (!view.viewed_array_buffer().is_shared_array_buffer()).then_some(view)
    }

    /// Whether storage lists all enumerable keys with their attributes.
    pub(crate) fn enumerable_own_properties_are_in_storage(&self) -> bool {
        // NB: The only additional own key of an array is "length", which is not enumerable.
        let methods = self.methods();
        self.own_properties_are_in_storage(methods) || core::ptr::eq(methods, &raw const ARRAY_OBJECT_METHODS)
    }

    fn can_read_named_values_directly(&self) -> bool {
        self.methods().internal_get.is_none() && self.has_only_data_slots()
    }

    /// The typed array [[Get]] reads non-index keys as an ordinary object does.
    pub(crate) fn typed_array_for_value_enumeration(&self) -> Option<&TypedArrayBase> {
        let view = self.typed_array_for_enumeration()?;
        self.has_only_data_slots().then_some(view)
    }

    fn has_only_data_slots(&self) -> bool {
        if self.has_static_placeholders() {
            return false;
        }
        // A writable property holds data (see attributes_for()). The check
        // above rules out static placeholders as well.
        if self.shape().has_default_string_properties_in_order() {
            return true;
        }
        // SAFETY: The tag check cannot modify the object or trigger collection.
        !contains_accessor(unsafe { self.named_property_values() })
    }

    /// # Safety
    /// The caller must not let the object or its storage move or be written to while reading the slice.
    #[inline]
    pub(crate) unsafe fn named_property_values(&self) -> &[Value] {
        let count = self.shape().property_count();
        if count == 0 {
            return &[];
        }
        assert!(count <= self.named_storage_capacity());
        // SAFETY: The named storage holds at least `count` values and the caller keeps it unchanged.
        unsafe { ak::slice_from_raw_parts(self.named_properties.get(), count as usize) }
    }

    /// Copy the packed elements and named values of an object with directly
    /// readable data properties in enumeration order.
    #[inline]
    pub(crate) fn packed_property_values(&self, vm: &Vm, defer_gc: &DeferGc<'_>) -> NewElements {
        // SAFETY: Collection is deferred, and only the new storage is written to.
        unsafe {
            let named = self.named_property_values();
            self.with_dense_elements(|elements| {
                if named.is_empty() {
                    NewElements::packed(vm, defer_gc, &[elements])
                } else if elements.is_empty() {
                    NewElements::packed(vm, defer_gc, &[named])
                } else {
                    NewElements::packed(vm, defer_gc, &[elements, named])
                }
            })
        }
    }

    /// Whether [[IsExtensible]] of this object is the ordinary one and the object is currently extensible.
    #[inline]
    pub fn is_ordinary_extensible(&self) -> bool {
        !self.shape().is_non_extensible() && self.methods().internal_is_extensible.is_none()
    }

    /// What [[IsExtensible]] of this object returns where it is the ordinary one, which runs no code, or `None`.
    pub fn ordinary_extensibility(&self) -> Option<bool> {
        self.methods()
            .internal_is_extensible
            .is_none()
            .then(|| self.extensible())
    }

    /// What this object's storage says `self.[[GetOwnProperty]](property_key)` gives, for the objects whose storage
    /// decides that and whose [[GetOwnProperty]] has no side effects.
    pub fn known_own_property(&self, property_key: &PropertyKey) -> KnownOwnProperty {
        if self.has_unimplemented_properties() || !self.indexed_storage_kind().has_default_attributes() {
            return KnownOwnProperty::Unknown;
        }
        // NB: Arrays are the objects with a magical length.
        if self.has_magical_length_property() {
            // NB: The "length" of an array is not in its shape, and never configurable.
            if *property_key == NAMES.length {
                return if self.has_writable_array_length() {
                    KnownOwnProperty::WritableData
                } else {
                    KnownOwnProperty::Unknown
                };
            }
        } else if !self.has_ordinary_get_own_property_for(property_key) {
            return KnownOwnProperty::Unknown;
        }
        if !self.shape().has_non_configurable_properties() {
            return KnownOwnProperty::ConfigurableOrAbsent;
        }
        match self.shape().lookup(property_key) {
            None => KnownOwnProperty::ConfigurableOrAbsent,
            Some(metadata) if metadata.attributes.is_configurable() => KnownOwnProperty::ConfigurableOrAbsent,
            // NB: Accessor properties are never writable.
            Some(metadata) if metadata.attributes.is_writable() => KnownOwnProperty::WritableData,
            Some(_) => KnownOwnProperty::Unknown,
        }
    }

    /// The one own property of an ordinary array not represented by a slot.
    pub(crate) fn array_length_property(&self) -> Option<ValueAndAttributes> {
        if !core::ptr::eq(self.methods(), &raw const ARRAY_OBJECT_METHODS) || self.has_unimplemented_properties() {
            return None;
        }
        let mut attributes = PropertyAttributes::default();
        attributes.set_writable(self.has_writable_array_length());
        Some(ValueAndAttributes::new(
            Value::from_f64(f64::from(self.indexed_array_like_size())),
            attributes,
        ))
    }

    /// Whether [[GetOwnProperty]] of this object is OrdinaryGetOwnProperty for `property_key`, so that the object's
    /// storage alone decides what it returns.
    pub fn has_ordinary_get_own_property_for(&self, property_key: &PropertyKey) -> bool {
        if self.has_unimplemented_properties() {
            return false;
        }
        if self.methods().internal_get_own_property.is_none() {
            return true;
        }
        // NB: An array's only unstored own property is "length".
        if self.has_magical_length_property() {
            return *property_key != NAMES.length;
        }
        // NB: ECMAScript function objects only answer lazily created "length", "name" and "prototype" properties
        //     themselves, until they created them.
        self.is_ecmascript_function_object()
            && !cast_ref::<Object, EcmascriptFunctionObject>(self).has_lazy_property(property_key)
    }

    /// The enumerable bit is part of the shape or the indexed storage. Reading
    /// it does not require the value or the getter and setter of an accessor.
    pub(crate) fn own_property_is_enumerable(&self, key: &PropertyKey) -> Option<bool> {
        // Array length is absent from storage and is not enumerable.
        if !self.has_magical_length_property() && !self.has_ordinary_get_own_property_for(key) {
            if key.is_number()
                && let Some(view) = self.typed_array_for_enumeration()
            {
                return Some((key.as_number() as usize) < view.length_or_zero());
            }
            return None;
        }
        if key.is_number() {
            let index = key.as_number();
            if self.indexed_storage_kind() == IndexedStorageKind::Dictionary {
                return Some(
                    self.indexed_dictionary()
                        .get(index)
                        .is_some_and(|entry| entry.attributes.is_enumerable()),
                );
            }
            return Some(self.indexed_has(index));
        }
        Some(
            self.shape()
                .lookup(key)
                .is_some_and(|metadata| metadata.attributes.is_enumerable()),
        )
    }

    // 7.3.13 HasOwnProperty ( O, P ), https://tc39.es/ecma262/#sec-hasownproperty
    pub fn has_own_property(&self, vm: &Vm, property_key: &PropertyKey) -> ThrowCompletionOr<bool> {
        // OPTIMIZATION: For most objects, an own property with a string key is a property of their shape.
        if property_key.is_string() && self.own_string_keyed_properties_are_in_shape() {
            return Ok(self.shape().lookup(property_key).is_some());
        }
        if property_key.is_number()
            && let Some(has_own_index) = self.methods().has_own_index
        {
            return Ok(has_own_index(self, property_key));
        }

        // OPTIMIZATION: Whether the ordinary [[GetOwnProperty]] finds a property only depends on the object's storage,
        //               so ask the storage without building the descriptor.
        if self.has_ordinary_get_own_property_for(property_key) {
            return Ok(self.storage_has(property_key));
        }

        // 1. Let desc be ? O.[[GetOwnProperty]](P).
        let descriptor = self.internal_get_own_property(vm, property_key)?;

        // 2. If desc is undefined, return false.
        // 3. Return true.
        Ok(descriptor.is_some())
    }

    // 7.3.16 SetIntegrityLevel ( O, level ), https://tc39.es/ecma262/#sec-setintegritylevel
    pub fn set_integrity_level(&self, vm: &Vm, level: IntegrityLevel) -> ThrowCompletionOr<bool> {
        if self.set_integrity_level_by_shape(vm, level) {
            return Ok(true);
        }

        // 1. Let status be ? O.[[PreventExtensions]]().
        let status = self.internal_prevent_extensions(vm)?;

        // 2. If status is false, return false.
        if !status {
            return Ok(false);
        }

        // 3. Let keys be ? O.[[OwnPropertyKeys]]().
        let keys = self.internal_own_property_keys(vm)?;

        // 4.a, 5.b. For each element k of keys, do
        for index in 0..keys.len() {
            let key = keys.get(index).expect("the index is in bounds");
            let property_key = PropertyKey::from_value(vm, key).must();
            let mut descriptor = PropertyDescriptor {
                configurable: Some(false),
                ..Default::default()
            };

            // 5.b.i-ii. Only freezing needs [[GetOwnProperty]]. A proxy
            // can observe the difference or remove a property during the loop.
            if level == IntegrityLevel::Frozen {
                let Some(current) = self.internal_get_own_property(vm, &property_key)? else {
                    continue;
                };
                if current.is_data_descriptor() {
                    descriptor.writable = Some(false);
                }
            }

            // 4.a.i, 5.b.ii.3. Perform ? DefinePropertyOrThrow(O, k, desc).
            self.define_property_or_throw(vm, &property_key, &mut descriptor)?;
        }

        // 6. Return true.
        Ok(true)
    }

    /// Update named and indexed attributes in bulk when preventing extensions and defining
    /// the properties cannot run code. An array has a separate length to make read-only.
    pub(crate) fn set_integrity_level_by_shape(&self, vm: &Vm, level: IntegrityLevel) -> bool {
        let shape = self.shape();
        let methods = self.methods();
        let is_array = core::ptr::eq(methods, &raw const ARRAY_OBJECT_METHODS);
        if shape.is_prototype_shape()
            || self.has_static_placeholders()
            || (!is_array
                && (!self.own_properties_are_in_storage(methods)
                    || methods.internal_prevent_extensions.is_some()
                    || methods.internal_define_own_property.is_some()))
        {
            return false;
        }

        if shape.is_dictionary() {
            self.dictionary_shape_to_change_in_place(vm)
                .set_integrity_level_without_transition(vm, level);
        } else {
            self.shape.set(shape.integrity_level_transition(vm, level));
        }
        // The shape already records that the object is no longer extensible.
        debug_assert!(self.shape().is_non_extensible());
        self.clear_flag(object_flag::IS_EXTENSIBLE);
        if self.indexed_storage_kind() != IndexedStorageKind::None {
            self.set_indexed_integrity_level(level);
        }
        if is_array && level == IntegrityLevel::Frozen {
            cast_ref::<_, Array>(self).make_length_read_only();
        }
        true
    }

    fn set_indexed_integrity_level(&self, level: IntegrityLevel) {
        use IndexedStorageKind as Kind;
        let kind = self.indexed_storage_kind();
        match kind {
            Kind::None | Kind::Frozen | Kind::HoleyFrozen => return,
            Kind::Dictionary => return self.indexed_dictionary().set_integrity_level(level),
            Kind::Shared => self.copy_shared_elements(0),
            Kind::Packed | Kind::Holey | Kind::Sealed | Kind::HoleySealed => {}
        }
        let packed = match level {
            IntegrityLevel::Sealed => Kind::Sealed,
            IntegrityLevel::Frozen => Kind::Frozen,
        };
        self.indexed_storage_kind
            .set(if kind.is_packed() { packed } else { packed.with_holes() });
    }

    // 7.3.17 TestIntegrityLevel ( O, level ), https://tc39.es/ecma262/#sec-testintegritylevel
    pub fn test_integrity_level(&self, vm: &Vm, level: IntegrityLevel) -> ThrowCompletionOr<bool> {
        if let Some(result) = self.test_integrity_level_without_running_code(level) {
            return Ok(result);
        }

        // 1. Let extensible be ? IsExtensible(O).
        let extensible = self.is_extensible(vm)?;

        // 2. If extensible is true, return false.
        // 3. NOTE: If the object is extensible, none of its properties are examined.
        if extensible {
            return Ok(false);
        }

        // 4. Let keys be ? O.[[OwnPropertyKeys]]().
        let keys = self.internal_own_property_keys(vm)?;

        // 5. For each element k of keys, do
        for index in 0..keys.len() {
            let key = keys.get(index).expect("the index is in bounds");
            let property_key = PropertyKey::from_value(vm, key).must();

            // a. Let currentDesc be ? O.[[GetOwnProperty]](k).
            // b. A complete accessor descriptor has no [[Writable]] field.
            //    The same test applies to its attributes as in storage.
            if let Some(current) = self.internal_get_own_property(vm, &property_key)?
                && !level.allows(current.attributes())
            {
                return Ok(false);
            }
        }

        // 6. Return true.
        Ok(true)
    }

    /// TestIntegrityLevel without running code where extensibility and the attributes
    /// in storage determine the result. Arrays have an additional non-configurable length.
    pub fn test_integrity_level_without_running_code(&self, level: IntegrityLevel) -> Option<bool> {
        let methods = self.methods();
        if methods.internal_is_extensible.is_some() {
            return None;
        }
        if self.extensible() {
            return Some(false);
        }
        let is_array = core::ptr::eq(methods, &raw const ARRAY_OBJECT_METHODS);
        if (!is_array && !self.own_properties_are_in_storage(methods)) || self.has_static_placeholders() {
            return None;
        }
        if level == IntegrityLevel::Frozen && is_array && self.has_writable_array_length() {
            return Some(false);
        }
        if self.indexed_array_like_size() != 0 && !self.indices_have_integrity_level(level) {
            return Some(false);
        }
        let shape = self.shape();
        if shape.has_integrity_level(level) {
            return Some(true);
        }
        Some(shape.all_properties(|key, metadata| key.is_private() || level.allows(metadata.attributes)))
    }

    fn indices_have_integrity_level(&self, level: IntegrityLevel) -> bool {
        let kind = self.indexed_storage_kind();
        if kind == IndexedStorageKind::Dictionary {
            return self.indexed_dictionary().has_integrity_level(level);
        }
        level.allows(kind.dense_attributes()) || self.indexed_real_size() == 0
    }

    // 7.3.24 EnumerableOwnPropertyNames ( O, kind ), https://tc39.es/ecma262/#sec-enumerableownpropertynames
    pub fn enumerable_own_property_names<'vm>(
        &self,
        vm: &'vm Vm,
        kind: PropertyKind,
    ) -> ThrowCompletionOr<MarkedVec<'vm, Value>> {
        // NOTE: This has been flattened for readability, so some `else` branches in the
        //       spec text have been replaced with `continue`s in the loop below.

        // 1. Let ownKeys be ? O.[[OwnPropertyKeys]]().

        // 2. Let properties be a new empty List.
        let properties = MarkedVec::with_capacity(vm, self.own_properties_count());

        let enumerability_is_snapshot = self.eligible_for_own_property_enumeration_fast_path();
        self.for_each_own_property_with_enumerability(vm, |property_key, enumerable| {
            // a. If Type(key) is String, then
            // i. Let desc be ? O.[[GetOwnProperty]](key).
            // ii. If desc is not undefined and desc.[[Enumerable]] is true, then
            // NB: On the fast path, `enumerable` was read for every property before the loop, and a getter run by Get
            //     can make it stale. Otherwise it was read for this property just now.
            if kind == PropertyKind::Key || !enumerability_is_snapshot {
                if !enumerable {
                    return Ok(());
                }
            } else {
                let descriptor =
                    self.internal_get_own_property_with_parts(vm, property_key, WantedAccessorParts::Neither)?;
                if descriptor.is_none_or(|descriptor| {
                    !descriptor
                        .enumerable
                        .expect("a property descriptor of an own property is complete")
                }) {
                    return Ok(());
                }
            }

            // 1. If kind is key, append key to properties.
            if kind == PropertyKind::Key {
                // 1. If kind is key, append key to properties.
                properties.push(property_key.to_value(vm));
                return Ok(());
            }

            // 2. Else,
            // a. Let value be ? Get(O, key).
            let value = self.get(vm, property_key)?;

            // b. If kind is value, append value to properties.
            if kind == PropertyKind::Value {
                properties.push(value);
                return Ok(());
            }

            // c. Else,
            // i. Assert: kind is key+value.
            assert!(kind == PropertyKind::KeyAndValue);

            // ii. Let entry be CreateArrayFromList(« key, value »).
            let realm = vm
                .current_realm()
                .expect("there is a current realm to create the entry in");
            let entry = Array::create_pair(vm, realm, property_key.to_value(vm), value);

            // iii. Append entry to properties.
            properties.push(Value::from_object(entry));

            Ok(())
        })?;

        // 4. Return properties.
        Ok(properties)
    }

    /// Whether [[Set]] of each property of `from` on this object creates a data property on it where it does not have
    /// the property: its prototypes have ordinary property lookup and [[Set]], and none of them has one of those
    /// properties as an accessor or as a data property that is not writable.
    pub fn set_of_properties_of_creates_them(&self, vm: &Vm, from: &Object) -> bool {
        let from_shape = from.shape();
        // OPTIMIZATION: The shape of `from` remembers which destination prototype chains allow creating
        //               its properties, for as long as it keeps the same dictionary generation.
        let validity = self
            .shape()
            .prototype()
            .and_then(|prototype| prototype.shape().prototype_chain_validity())
            .filter(|validity| validity.is_valid());
        if validity.is_some_and(|validity| from_shape.set_of_properties_was_found_to_create_them(validity)) {
            return true;
        }

        let object_prototype = vm.current_realm().map(|realm| realm.object_prototype());
        let mut prototype = self.shape().prototype();
        while let Some(current) = prototype {
            // NB: %Object.prototype% only has an exotic [[SetPrototypeOf]].
            let is_ordinary = Some(current) == object_prototype || current.has_ordinary_named_property_lookup_and_set();
            if !is_ordinary || current.indexed_storage_kind() != IndexedStorageKind::None {
                return false;
            }
            let current_shape = current.shape();
            if !from_shape.all_properties(|key, _| {
                current_shape.lookup(key).is_none_or(|metadata| {
                    metadata.attributes.is_writable() && !current.get_direct(metadata.offset).is_accessor()
                })
            }) {
                return false;
            }
            prototype = current_shape.prototype();
        }
        if let Some(validity) = validity {
            from_shape.note_set_of_properties_creates_them(vm, validity);
        }
        true
    }

    /// Whether defining this property has the ordinary behavior, including the
    /// extensibility check, and looking up the current value needs no initialization.
    #[inline]
    pub(crate) fn can_define_own_property_in_storage(&self, property_key: &PropertyKey) -> bool {
        let methods = self.methods();
        if self.has_static_placeholders() || methods.internal_is_extensible.is_some() {
            return false;
        }
        // NB: Indexed storage updates the length of an array. This also implements
        //     Array's [[DefineOwnProperty]] once we have checked it can grow.
        //     Arrays of host classes with hooks have a method table of their own.
        if core::ptr::eq(methods, &raw const ARRAY_OBJECT_METHODS) {
            return !self.has_unimplemented_properties()
                && *property_key != NAMES.length
                && (!property_key.is_number()
                    || property_key.as_number() < self.indexed_array_like_size()
                    || self.has_writable_array_length());
        }
        methods.internal_define_own_property.is_none() && self.has_ordinary_get_own_property_for(property_key)
    }

    /// Whether [[GetPrototypeOf]], [[GetOwnProperty]], [[DefineOwnProperty]], [[Set]] and [[IsExtensible]] of this
    /// object are the ordinary ones. The internal methods of an object never change.
    fn has_ordinary_property_methods(&self) -> bool {
        let methods = self.methods();
        // NB: Most objects have the ordinary methods themselves.
        core::ptr::eq(methods, &raw const ORDINARY_OBJECT_METHODS)
            || (methods.internal_get_prototype_of.is_none()
                && methods.internal_get_own_property.is_none()
                && methods.internal_define_own_property.is_none()
                && methods.internal_set.is_none()
                && methods.internal_is_extensible.is_none())
    }

    /// Whether the own properties of this object that are not array indices are the properties of its shape, with the
    /// values in its storage.
    pub fn own_named_properties_are_those_of_its_shape(&self) -> bool {
        self.eligible_for_own_property_enumeration_fast_path()
            && !self.has_static_placeholders()
            && !self.may_interfere_with_indexed_property_access()
            && !self.has_parameter_map()
            && !self.is_ecmascript_function_object()
    }

    /// OPTIMIZATION: An ordinary object that gets the own enumerable properties of `from`, none of whose properties is
    ///               an accessor, changes the values of those it has and gets the others in order, as data properties
    ///               with the default attributes and the values of `from`. Where it has the properties as writable data
    ///               properties, or with the default attributes for CreateDataProperty, that only depends on the shapes
    ///               of the two objects: the shape of `from` keeps a plan of the resulting shape and the slots the
    ///               values go to (see `CopyPlan`), and the values are copied in one go. With [[Set]], properties it
    ///               does not have are created when nothing on the prototype chain takes them. Returns whether the
    ///               properties were copied this way.
    pub fn copy_properties_in_one_go(&self, vm: &Vm, from: &Object, copy_with: CopyPropertiesWith) -> bool {
        if from.indexed_storage_kind() != IndexedStorageKind::None {
            return copy_with == CopyPropertiesWith::Set && self.try_assign_indexed_properties(from);
        }
        let target_shape = self.shape();
        let from_shape = from.shape();
        // NB: A dictionary shape changes in place, so it neither keeps plans nor is the target shape of one. Objects of
        //     a prototype shape tell what depends on them of changes to their properties.
        if target_shape.is_dictionary()
            || target_shape.is_prototype_shape()
            || !self.has_ordinary_property_methods()
            || self.has_unimplemented_properties()
            || self.has_static_placeholders()
            || self.has_global_object_flag()
            || !from.has_ordinary_own_properties()
            || !from.can_read_named_values_directly()
        {
            return false;
        }
        if from_shape.property_count() == 0 {
            return true;
        }
        // A dictionary's keys and values can be copied in slot order onto an empty object.
        // Cloning the table also preserves the enumeration order after deletions.
        if from_shape.is_dictionary() {
            if target_shape.property_count() != 0
                || target_shape.is_non_extensible()
                || !from_shape.has_only_default_properties()
                || !self.can_add_copied_properties(vm, from, copy_with == CopyPropertiesWith::Set)
            {
                return false;
            }
            let result_shape = target_shape.create_dictionary_transition_with_properties_of(vm, &from_shape);
            self.clone_named_properties(result_shape, from);
            return true;
        }
        // Copy plans do not transition to a dictionary.
        if from_shape.property_count() > MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY {
            return false;
        }
        if target_shape == from_shape {
            return self.copy_values_onto_object_of_same_shape(vm, from, copy_with);
        }
        self.copy_properties_in_one_go_with_plan(vm, from, copy_with, target_shape, from_shape)
    }

    fn can_assign_indices(&self) -> bool {
        self.indexed_storage_kind() != IndexedStorageKind::Dictionary
            && self.extensible()
            && !self.shape().is_prototype_shape()
            && !self.has_global_object_flag()
            && !self.has_unimplemented_properties()
            && !self.requires_slow_add_own_property()
            && self.has_no_inherited_indices()
            && (!self.has_magical_length_property() || self.has_writable_array_length())
    }

    /// Assign a string's or typed array's indices if they cover the target's entire indexed
    /// storage. Build all values before installing the new buffer.
    pub(crate) fn try_assign_all_indices(
        &self,
        vm: &Vm,
        count: usize,
        fill: impl FnOnce(&DeferGc<'_>, &mut [Value]),
    ) -> bool {
        if count == 0 {
            return true;
        }
        if count > value_storage::MAX_CAPACITY as usize
            || count < self.indexed_array_like_size() as usize
            || !self.can_assign_indices()
        {
            return false;
        }
        self.replace_indices(vm, count, IndexedStorageKind::Packed, fill);
        true
    }

    /// Build new dense storage in one go. The caller has either checked that
    /// writing the indices is unobservable or is initializing a fresh object.
    pub(crate) fn replace_indices(
        &self,
        vm: &Vm,
        count: usize,
        kind: IndexedStorageKind,
        fill: impl FnOnce(&DeferGc<'_>, &mut [Value]),
    ) {
        assert!(matches!(kind, IndexedStorageKind::Packed | IndexedStorageKind::Holey));
        let defer_gc = DeferGc::new(vm);
        let mut elements = NewElements::allocate(vm, &defer_gc, count);
        fill(&defer_gc, elements.values_mut(&defer_gc));
        self.free_indexed_elements();
        self.adopt_indexed_elements(elements.values);
        self.indexed_storage_kind.set(kind);
        self.set_indexed_array_like_size_field(elements.count);
    }

    /// Handle an indexed source in one go only when all Sets are ordinary data property writes.
    /// In particular, assigning an array neither copies its length nor visits its holes.
    fn try_assign_indexed_properties(&self, from: &Object) -> bool {
        if from.shape().property_count() != 0
            || from.indexed_storage_kind() == IndexedStorageKind::Dictionary
            || !from.enumerable_own_properties_are_in_storage()
            || !from.can_read_named_values_directly()
            || !self.can_assign_indices()
        {
            return false;
        }
        if core::ptr::eq(self, from) {
            return true;
        }
        if from.indexed_storage_kind().is_packed()
            && matches!(
                self.indexed_storage_kind(),
                IndexedStorageKind::None | IndexedStorageKind::Packed
            )
        {
            // SAFETY: The objects are distinct and updating the target cannot run user code or collect.
            unsafe { from.with_dense_elements(|values| self.assign_packed_elements(values)) };
        } else {
            from.for_each_indexed_property(|index, element| self.indexed_put(index, element.value, DEFAULT_ATTRIBUTES));
        }
        true
    }

    fn can_add_copied_properties(&self, vm: &Vm, from: &Object, needs_prototype_check: bool) -> bool {
        !self.requires_slow_add_own_property()
            && (!needs_prototype_check || self.set_of_properties_of_creates_them(vm, from))
    }

    /// The copy of the own enumerable properties of `from` onto this object, which has the same shape, like `from`
    /// itself: the object has each property in the slot that `from` has it in, with the same attributes, so the copy
    /// changes no shape, and only values where the object takes them all without running code. Needs no plan.
    fn copy_values_onto_object_of_same_shape(&self, vm: &Vm, from: &Object, copy_with: CopyPropertiesWith) -> bool {
        let shape = self.shape();
        if shape.has_default_string_properties_in_order() {
            if core::ptr::eq(self, from) {
                return true;
            }
            // NB: The target is neither a prototype nor the global object. Still check its slots,
            //     as a slot can hold a lazy function or accessor.
            if !self.has_only_data_slots() {
                return false;
            }
            self.copy_direct_from(from, shape.property_count());
            return true;
        }
        let takes = |attributes: PropertyAttributes| match copy_with {
            CopyPropertiesWith::Set => attributes.is_writable(),
            CopyPropertiesWith::CreateDataProperty => attributes == DEFAULT_ATTRIBUTES,
        };
        if !shape.all_properties(|_, metadata| {
            !metadata.attributes.is_enumerable()
                || (takes(metadata.attributes) && !self.get_direct(metadata.offset).is_accessor())
        }) {
            return false;
        }
        // NB: An object copied onto itself keeps its values.
        if core::ptr::eq(self, from) {
            return true;
        }
        shape.for_each_property_in_insertion_order(|_, metadata| {
            if metadata.attributes.is_enumerable() {
                self.replace_direct(vm, metadata.offset, from.get_direct(metadata.offset));
            }
            ControlFlow::Continue(())
        });
        true
    }

    fn copy_properties_in_one_go_with_plan(
        &self,
        vm: &Vm,
        from: &Object,
        copy_with: CopyPropertiesWith,
        target_shape: Gc<Shape>,
        from_shape: Gc<Shape>,
    ) -> bool {
        let (plan_index, result_shape, facts, needs_prototype_check) =
            match from_shape.find_copy_plan(target_shape, copy_with) {
                Some(found) => found,
                None => {
                    let onto_new_object_shape = vm
                        .current_realm()
                        .is_some_and(|realm| realm.new_object_shape() == target_shape);
                    let Some(index) = from_shape.place_for_copy_plan(onto_new_object_shape) else {
                        return false;
                    };
                    let (plan, result_shape) = Self::make_copy_plan(vm, target_shape, &from_shape);
                    let facts = plan.facts;
                    from_shape.keep_copy_plan(vm, index, plan);
                    (index, result_shape, facts, copy_with == CopyPropertiesWith::Set)
                }
            };
        if !facts.takes_existing(copy_with) {
            return false;
        }
        let adds = result_shape != target_shape;
        if adds && !self.can_add_copied_properties(vm, from, needs_prototype_check) {
            return false;
        }

        // NB: The first transition of the plan from the shape of the object marked the shape unstable, as the object
        //     leaves it without a transition away from it.
        debug_assert!(!adds || !target_shape.is_stable());
        if facts.keeps_slots {
            self.clone_named_properties(result_shape, from);
            return true;
        }
        let existing_count = target_shape.property_count();
        from_shape.with_copy_plan(plan_index, |plan| {
            if facts.changes_existing
                && plan
                    .moves
                    .iter()
                    .any(|copy_move| copy_move.to < existing_count && self.get_direct(copy_move.to).is_accessor())
            {
                return false;
            }
            if adds {
                self.unsafe_set_shape(result_shape);
            }
            self.move_direct_from(from, &plan.moves);
            true
        })
    }

    /// The plan of the copy of the own enumerable properties of an object of the shape `from_shape` to an object of the
    /// shape `target_shape` (see copy_properties_in_one_go()), which must be neither a dictionary shape nor a prototype
    /// shape. Where the copy needs more, the plan is one that no object takes, so that later copies between the two
    /// shapes go to the loop at once: for shapes that are not extensible where the copy adds properties, and for copies
    /// past the size of shapes that are not dictionaries. Neither changes later for the two shapes.
    fn make_copy_plan(vm: &Vm, target_shape: Gc<Shape>, from_shape: &Shape) -> (CopyPlan, Gc<Shape>) {
        debug_assert!(
            !target_shape.is_dictionary()
                && !target_shape.is_prototype_shape()
                && !core::ptr::eq(&raw const *target_shape, from_shape)
        );
        let taken_by_none = || {
            let plan = CopyPlan {
                target: GcWeak::new(vm.heap(), target_shape),
                result: GcWeak::new(vm.heap(), target_shape),
                facts: CopyFacts {
                    changes_existing: false,
                    existing_are_writable: false,
                    existing_are_default: false,
                    keeps_slots: false,
                },
                moves: Box::default(),
            };
            (plan, target_shape)
        };
        let property_count = from_shape.property_count();
        let mut result = target_shape;
        let mut moves = Vec::with_capacity(property_count as usize);
        let mut existing_are_writable = true;
        let mut existing_are_default = true;
        // NB: The own property keys of an object have its strings before its symbols, whatever the order it got them
        //     in, and the object gets the properties it does not have in that order.
        for enum_index in 0..property_count {
            let (property_key, metadata) = from_shape.property_at_enum_index(enum_index);
            if !metadata.attributes.is_enumerable() {
                continue;
            }
            let to = match target_shape.lookup(&property_key) {
                Some(existing) => {
                    existing_are_writable &= existing.attributes.is_writable();
                    existing_are_default &= existing.attributes == DEFAULT_ATTRIBUTES;
                    existing.offset
                }
                None => {
                    if target_shape.is_non_extensible()
                        || result.property_count() >= MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY
                    {
                        return taken_by_none();
                    }
                    result = result.create_put_transition(vm, &property_key, DEFAULT_ATTRIBUTES);
                    result.property_count() - 1
                }
            };
            moves.push(CopyMove {
                from: metadata.offset,
                to,
            });
        }
        let keeps_slots = target_shape.property_count() == 0
            && moves.len() == property_count as usize
            && moves.iter().all(|copy_move| copy_move.from == copy_move.to);
        let changes_existing = moves
            .iter()
            .any(|copy_move| copy_move.to < target_shape.property_count());
        let plan = CopyPlan {
            target: GcWeak::new(vm.heap(), target_shape),
            result: GcWeak::new(vm.heap(), result),
            facts: CopyFacts {
                changes_existing,
                existing_are_writable,
                existing_are_default,
                keeps_slots,
            },
            moves: moves.into_boxed_slice(),
        };
        (plan, result)
    }

    /// OPTIMIZATION: Puts the own enumerable properties of `from` that are not array indices on this object, where
    ///               `from` has them as own_named_properties_are_those_of_its_shape() says: the keys come from its
    ///               shape and the values from its storage, for as long as it keeps the shape. Where this object holds
    ///               its properties in its shape and its storage alone, a data property it has takes the value, and a
    ///               property it lacks is added, without the internal methods.
    pub fn copy_named_properties_of(
        &self,
        vm: &Vm,
        from: &Object,
        copy_with: CopyPropertiesWith,
        is_excluded: impl Fn(&PropertyKey) -> bool,
    ) -> ThrowCompletionOr<()> {
        let from_shape = from.shape();
        let property_count = from_shape.property_count();
        if property_count == 0 {
            return Ok(());
        }
        let generation = from_shape.dictionary_generation();
        // NB: A dictionary shape changes in place, so its properties are read out first.
        let dictionary_properties = from_shape.is_dictionary().then(|| {
            let properties = MarkedVec::with_capacity(vm, property_count as usize);
            from_shape.for_each_property_in_insertion_order(|property_key, metadata| {
                properties.push((
                    property_key.clone(),
                    metadata.offset,
                    metadata.attributes.is_enumerable(),
                ));
                ControlFlow::Continue(())
            });
            properties
        });

        // NB: This is computed at the first property this object lacks. Only code that runs meanwhile (a getter of
        //     `from`, or what [[Set]] calls) can change it, so it is computed only while no code has run, when `from`
        //     still has `from_shape`, and becomes false once code has run.
        let mut adds_directly: Option<bool> = None;
        let has_ordinary_property_methods = self.has_ordinary_property_methods();

        // NB: The own property keys of an object have its strings before its symbols.
        for symbols in [false, true] {
            let mut has_other_keys = false;
            for index in 0..property_count {
                let (property_key, offset, is_enumerable) = match &dictionary_properties {
                    Some(properties) => properties.get(index as usize).expect("the index is in bounds"),
                    None => {
                        let (property_key, metadata) = from_shape.property_at_enum_index(index);
                        (property_key, metadata.offset, metadata.attributes.is_enumerable())
                    }
                };
                if property_key.is_symbol() != symbols {
                    has_other_keys = true;
                    continue;
                }
                if is_excluded(&property_key) {
                    continue;
                }

                let value = if from.shape() == from_shape
                    && from_shape.dictionary_generation() == generation
                    && !from.has_static_placeholders()
                {
                    if !is_enumerable {
                        continue;
                    }
                    let value = from.get_direct(offset);
                    if value.is_accessor() {
                        adds_directly = Some(false);
                        from.get(vm, &property_key)?
                    } else {
                        value
                    }
                } else {
                    let descriptor =
                        from.internal_get_own_property_with_parts(vm, &property_key, WantedAccessorParts::Neither)?;
                    if !descriptor.is_some_and(|descriptor| descriptor.attributes().is_enumerable()) {
                        continue;
                    }
                    from.get(vm, &property_key)?
                };

                // NB: Where this object has the ordinary internal methods and none of its properties waits for its
                //     value, its shape and its storage alone hold its properties that are not array indices. Its
                //     internal methods are fixed, but code that runs meanwhile can change its flags for properties
                //     that are not implemented and for static placeholders, so those are checked for each property.
                let has_plain_named_properties = has_ordinary_property_methods
                    && !self.has_unimplemented_properties()
                    && !self.has_static_placeholders();
                if has_plain_named_properties {
                    match self.shape().lookup(&property_key) {
                        Some(metadata) => {
                            let takes_value = match copy_with {
                                CopyPropertiesWith::Set => metadata.attributes.is_writable(),
                                CopyPropertiesWith::CreateDataProperty => metadata.attributes == DEFAULT_ATTRIBUTES,
                            };
                            if takes_value && !self.get_direct(metadata.offset).is_accessor() {
                                self.replace_direct(vm, metadata.offset, value);
                                continue;
                            }
                        }
                        None => {
                            let adds = *adds_directly.get_or_insert_with(|| {
                                has_plain_named_properties
                                    && self.is_ordinary_extensible()
                                    && !self.requires_slow_add_own_property()
                                    && (copy_with == CopyPropertiesWith::CreateDataProperty
                                        || self.set_of_properties_of_creates_them(vm, from))
                            });
                            if adds {
                                self.storage_add(vm, &property_key, ValueAndAttributes::new(value, DEFAULT_ATTRIBUTES));
                                continue;
                            }
                        }
                    }
                }
                match copy_with {
                    CopyPropertiesWith::Set => {
                        adds_directly = Some(false);
                        self.set(vm, &property_key, value, ShouldThrowExceptions::Yes)?;
                    }
                    CopyPropertiesWith::CreateDataProperty => {
                        self.create_data_property_or_throw(vm, &property_key, value).must();
                    }
                }
            }
            if !has_other_keys {
                break;
            }
        }
        Ok(())
    }

    // 7.3.26 CopyDataProperties ( target, source, excludedItems ), https://tc39.es/ecma262/#sec-copydataproperties
    // 14.6 CopyDataProperties ( target, source, excludedItems, excludedKeys [ , excludedValues ] ), https://tc39.es/proposal-temporal/#sec-copydataproperties
    pub fn copy_data_properties(
        &self,
        vm: &Vm,
        source: Value,
        excluded_keys: &[PropertyKey],
        excluded_values: &[Value],
    ) -> ThrowCompletionOr<()> {
        // 1. If source is either undefined or null, return unused.
        if source.is_nullish() {
            return Ok(());
        }

        // 2. Let from be ! ToObject(source).
        let from = source.to_object(vm).must();

        // OPTIMIZATION: A new ordinary object takes a copy of the properties of an ordinary source directly.
        if excluded_keys.is_empty()
            && excluded_values.is_empty()
            && self.copy_properties_in_one_go(vm, &from, CopyPropertiesWith::CreateDataProperty)
        {
            return Ok(());
        }

        // OPTIMIZATION: The properties of an ordinary source are read from its shape and its storage.
        if excluded_values.is_empty()
            && from.indexed_storage_kind() != IndexedStorageKind::Dictionary
            && from.own_named_properties_are_those_of_its_shape()
        {
            // NB: With no previous indices or exclusions the target gets exactly the source's
            //     dense elements. Creating data properties does not consult the prototype.
            if excluded_keys.is_empty()
                && self.indexed_storage_kind() == IndexedStorageKind::None
                && core::ptr::eq(self.methods(), &raw const ORDINARY_OBJECT_METHODS)
                && self.extensible()
            {
                self.set_dense_slice(&from, 0, from.indexed_packed_element_count());
            } else {
                from.for_each_indexed_property(|index, element| {
                    let key = PropertyKey::from(index);
                    if !excluded_keys.contains(&key) {
                        self.create_data_property_or_throw(vm, &key, element.value).must();
                    }
                });
            }
            return self.copy_named_properties_of(vm, &from, CopyPropertiesWith::CreateDataProperty, |property_key| {
                excluded_keys.contains(property_key)
            });
        }

        // 3. Let keys be ? from.[[OwnPropertyKeys]]().
        let keys = from.internal_own_property_keys(vm)?;

        // 4. For each element nextKey of keys, do
        for index in 0..keys.len() {
            let next_key_value = keys.get(index).expect("the index is in bounds");
            let next_key = PropertyKey::from_value(vm, next_key_value).must();

            // a. Let excluded be false.
            // b. For each element e of excludedKeys, do
            //    i. If SameValue(e, nextKey) is true, then
            //        1. Set excluded to true.
            if excluded_keys.contains(&next_key) {
                continue;
            }

            // c. If excluded is false, then

            // i. Let desc be ? from.[[GetOwnProperty]](nextKey).
            let descriptor = from.internal_get_own_property_with_parts(vm, &next_key, WantedAccessorParts::Neither)?;

            // ii. If desc is not undefined and desc.[[Enumerable]] is true, then
            if let Some(descriptor) = descriptor
                && descriptor.attributes().is_enumerable()
            {
                // 1. Let propValue be ? Get(from, nextKey).
                let property_value = from.get(vm, &next_key)?;

                // 2. If excludedValues is present, then
                //     a. For each element e of excludedValues, do
                //         i. If SameValue(e, propValue) is true, then
                //             i. Set excluded to true.
                // 3. If excluded is false, Perform ! CreateDataPropertyOrThrow(target, nextKey, propValue).
                let is_excluded_value = excluded_values
                    .iter()
                    .any(|excluded_value| same_value(*excluded_value, property_value));
                if !is_excluded_value {
                    self.create_data_property_or_throw(vm, &next_key, property_value).must();
                }
            }
        }

        // 5. Return unused.
        Ok(())
    }

    // 7.3.27 PrivateElementFind ( O, P ), https://tc39.es/ecma262/#sec-privateelementfind
    /// The private element as the property the object stores under the symbol of P, which no other code sees: a field
    /// is a writable data property, a method a read-only data property and an accessor an accessor property, none of
    /// them enumerable.
    pub fn private_element_find(&self, name: &PrivateName) -> Option<ValueAndAttributes> {
        // 1. If O.[[PrivateElements]] contains a PrivateElement pe such that pe.[[Key]] is P, then
        //    a. Return pe.
        // 2. Return empty.
        self.storage_get_symbol(&name.property_key())
    }

    // 7.3.28 PrivateFieldAdd ( O, P, value ), https://tc39.es/ecma262/#sec-privatefieldadd
    pub fn private_field_add(&self, vm: &Vm, name: &PrivateName, value: Value) -> ThrowCompletionOr<()> {
        // 1. If the host is a web browser, then
        //    a. Perform ? HostEnsureCanAddPrivateElement(O).
        // NOTE: Since LibJS has no way of knowing whether it is in a browser we just always call the hook.
        (vm.host_ensure_can_add_private_element())(vm, self)?;

        // 2. Let entry be PrivateElementFind(O, P).
        // 3. If entry is not empty, throw a TypeError exception.
        if self.private_element_find(name).is_some() {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::PrivateFieldAlreadyDeclared,
                &[&name.description],
            );
        }

        // 4. Append PrivateElement { [[Key]]: P, [[Kind]]: field, [[Value]]: value } to O.[[PrivateElements]].
        self.storage_add(
            vm,
            &name.property_key(),
            ValueAndAttributes::new(value, PropertyAttributes::new(Attribute::WRITABLE)),
        );
        // NB: The private element is state of the object that the embedder can't recreate.
        self.preserve_identity();

        // 5. Return unused.
        Ok(())
    }

    // 7.3.29 PrivateMethodOrAccessorAdd ( O, method ), https://tc39.es/ecma262/#sec-privatemethodoraccessoradd
    pub fn private_method_or_accessor_add(&self, vm: &Vm, element: &PrivateElement) -> ThrowCompletionOr<()> {
        // 1. Assert: method.[[Kind]] is either method or accessor.
        assert!(element.kind == PrivateElementKind::Method || element.kind == PrivateElementKind::Accessor);
        assert!((element.kind == PrivateElementKind::Accessor) == element.value.is_accessor());

        // 2. If the host is a web browser, then
        //    a. Perform ? HostEnsureCanAddPrivateElement(O).
        // NOTE: Since LibJS has no way of knowing whether it is in a browser we just always call the hook.
        (vm.host_ensure_can_add_private_element())(vm, self)?;

        // 3. Let entry be PrivateElementFind(O, method.[[Key]]).
        // 4. If entry is not empty, throw a TypeError exception.
        if self.private_element_find(&element.key).is_some() {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::PrivateFieldAlreadyDeclared,
                &[&element.key.description],
            );
        }

        // 5. Append method to O.[[PrivateElements]].
        self.storage_add(
            vm,
            &element.key.property_key(),
            ValueAndAttributes::new(element.value, PropertyAttributes::default()),
        );
        // NB: The private element is state of the object that the embedder can't recreate.
        self.preserve_identity();

        // 6. Return unused.
        Ok(())
    }

    // 7.3.31 PrivateGet ( O, P ), https://tc39.es/ecma262/#sec-privateget
    pub fn private_get(
        &self,
        vm: &Vm,
        name: &PrivateName,
        cacheable_metadata: &mut CacheableGetPropertyMetadata,
    ) -> ThrowCompletionOr<Value> {
        // 1. Let entry be PrivateElementFind(O, P).
        let entry = self.private_element_find(name);

        // 2. If entry is empty, throw a TypeError exception.
        let Some(entry) = entry else {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::PrivateFieldDoesNotExistOnObject,
                &[&name.description],
            );
        };

        // 3. If entry.[[Kind]] is either field or method, then
        if !entry.value.is_accessor() {
            cacheable_metadata.r#type = CacheableGetPropertyMetadataType::GetOwnProperty;
            cacheable_metadata.property_offset = entry.property_offset;

            // a. Return entry.[[Value]].
            return Ok(entry.value);
        }

        // Assert: entry.[[Kind]] is accessor.

        // 6. Let getter be entry.[[Get]].
        let getter = entry.value.as_accessor().getter(vm);

        // 5. If entry.[[Get]] is undefined, throw a TypeError exception.
        let Some(getter) = getter else {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::PrivateFieldGetAccessorWithoutGetter,
                &[&name.description],
            );
        };

        // 7. Return ? Call(getter, O).
        call_function_object(vm, getter, Value::from_object(self.as_gc()), &[])
    }

    // 7.3.32 PrivateSet ( O, P, value ), https://tc39.es/ecma262/#sec-privateset
    pub fn private_set(
        &self,
        vm: &Vm,
        name: &PrivateName,
        value: Value,
        cacheable_metadata: &mut CacheableSetPropertyMetadata,
    ) -> ThrowCompletionOr<()> {
        // 1. Let entry be PrivateElementFind(O, P).
        let entry = self.private_element_find(name);

        // 2. If entry is empty, throw a TypeError exception.
        let Some(entry) = entry else {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::PrivateFieldDoesNotExistOnObject,
                &[&name.description],
            );
        };

        // 3. If entry.[[Kind]] is field, then
        if entry.attributes.is_writable() {
            // a. Set entry.[[Value]] to value.
            let offset = entry.property_offset.expect("a private element is a named property");
            self.replace_direct(vm, offset, value);

            // NB: Caches write to slots without noting it, which those of a global object need.
            if !self.has_global_object_flag() {
                self.shape().note_slot_written_by_caches(vm, offset);
                cacheable_metadata.r#type = CacheableSetPropertyMetadataType::ChangeOwnProperty;
                cacheable_metadata.property_offset = Some(offset);
                cacheable_metadata.writes_data_property = true;
            }
            return Ok(());
        }
        // 4. Else if entry.[[Kind]] is method, then
        else if !entry.value.is_accessor() {
            // a. Throw a TypeError exception.
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::PrivateFieldSetMethod,
                &[&name.description],
            );
        }

        // 5. Else,

        // a. Assert: entry.[[Kind]] is accessor.

        // c. Let setter be entry.[[Set]].
        let setter = entry.value.as_accessor().setter(vm);

        // b. If entry.[[Set]] is undefined, throw a TypeError exception.
        let Some(setter) = setter else {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::PrivateFieldSetAccessorWithoutSetter,
                &[&name.description],
            );
        };

        // d. Perform ? Call(setter, O, « value »).
        call_function_object(vm, setter, Value::from_object(self.as_gc()), &[value])?;

        // 6. Return unused.
        Ok(())
    }

    // 7.3.33 DefineField ( receiver, fieldRecord ), https://tc39.es/ecma262/#sec-definefield
    pub fn define_field(&self, vm: &Vm, field: &ClassFieldDefinition) -> ThrowCompletionOr<()> {
        // 1. Let fieldName be fieldRecord.[[Name]].
        let field_name = &field.name;

        // 2. Let initializer be fieldRecord.[[Initializer]].
        let initializer = field.initializer;

        let mut init_value = Value::UNDEFINED;

        // 3. If initializer is not empty, then
        match initializer {
            // OPTIMIZATION: If the initializer is a value (from a literal), we can skip the call.
            ClassFieldInitializer::Value(initializer_value) => init_value = initializer_value,
            ClassFieldInitializer::Function(initializer_function) => {
                // a. Let initValue be ? Call(initializer, receiver).
                init_value =
                    call_function_object(vm, initializer_function.upcast(), Value::from_object(self.as_gc()), &[])?;
            }
            // 4. Else, let initValue be undefined.
            ClassFieldInitializer::Empty => {}
        }

        self.define_field_with_value(vm, field_name, init_value)
    }

    /// Steps 5 to 7 of DefineField.
    pub fn define_field_with_value(
        &self,
        vm: &Vm,
        field_name: &ClassElementName,
        init_value: Value,
    ) -> ThrowCompletionOr<()> {
        match field_name {
            // 5. If fieldName is a Private Name, then
            ClassElementName::PrivateName(private_name) => {
                // a. Perform ? PrivateFieldAdd(receiver, fieldName, initValue).
                self.private_field_add(vm, private_name, init_value)?;
            }
            // 6. Else,
            ClassElementName::PropertyKey(property_key) => {
                // a. Assert: IsPropertyKey(fieldName) is true.
                // b. Perform ? CreateDataPropertyOrThrow(receiver, fieldName, initValue).
                self.create_data_property_or_throw(vm, property_key, init_value)?;
            }
        }

        // 7. Return unused.
        Ok(())
    }

    // 7.3.34 InitializeInstanceElements ( O, constructor ), https://tc39.es/ecma262/#sec-initializeinstanceelements
    pub fn initialize_instance_elements(
        &self,
        vm: &Vm,
        constructor: Gc<EcmascriptFunctionObject>,
    ) -> ThrowCompletionOr<()> {
        // 1. Let methods be the value of constructor.[[PrivateMethods]].
        // 2. For each PrivateElement method of methods, do
        for index in 0..constructor.private_methods_count() {
            // a. Perform ? PrivateMethodOrAccessorAdd(O, method).
            self.private_method_or_accessor_add(vm, &constructor.private_method(index))?;
        }

        // 3. Let fields be the value of constructor.[[Fields]].
        // 4. For each element fieldRecord of fields, do
        for index in 0..constructor.fields_count() {
            // a. Perform ? DefineField(O, fieldRecord).
            self.define_field(vm, &constructor.field(index))?;
        }

        // 5. Return unused.
        Ok(())
    }

    // The internal methods, which dispatch through the object's class.

    /// Whether [[GetPrototypeOf]] of the object is OrdinaryGetPrototypeOf(), which reads the prototype of its shape.
    pub fn has_ordinary_get_prototype_of(&self) -> bool {
        self.methods().internal_get_prototype_of.is_none()
    }

    pub fn internal_get_prototype_of(&self, vm: &Vm) -> ThrowCompletionOr<Option<Gc<Object>>> {
        match self.methods().internal_get_prototype_of {
            Some(internal_get_prototype_of) => internal_get_prototype_of(self, vm),
            None => self.ordinary_get_prototype_of(vm),
        }
    }

    pub fn has_ordinary_set_prototype_of(&self) -> bool {
        self.methods().internal_set_prototype_of.is_none()
    }

    pub fn internal_set_prototype_of(&self, vm: &Vm, prototype: Option<Gc<Object>>) -> ThrowCompletionOr<bool> {
        (self
            .methods()
            .internal_set_prototype_of
            .unwrap_or(Object::ordinary_set_prototype_of))(self, vm, prototype)
    }

    pub fn internal_is_extensible(&self, vm: &Vm) -> ThrowCompletionOr<bool> {
        match self.methods().internal_is_extensible {
            Some(internal_is_extensible) => internal_is_extensible(self, vm),
            None => self.ordinary_is_extensible(vm),
        }
    }

    pub fn internal_prevent_extensions(&self, vm: &Vm) -> ThrowCompletionOr<bool> {
        (self
            .methods()
            .internal_prevent_extensions
            .unwrap_or(Object::ordinary_prevent_extensions))(self, vm)
    }

    pub fn internal_get_own_property(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
    ) -> ThrowCompletionOr<Option<PropertyDescriptor>> {
        (self
            .methods()
            .internal_get_own_property
            .unwrap_or(Object::ordinary_get_own_property))(self, vm, property_key)
    }

    pub fn internal_define_own_property(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        property_descriptor: &mut PropertyDescriptor,
        precomputed_get_own_property: Option<&Option<PropertyDescriptor>>,
    ) -> ThrowCompletionOr<bool> {
        (self
            .methods()
            .internal_define_own_property
            .unwrap_or(Object::ordinary_define_own_property))(
            self,
            vm,
            property_key,
            property_descriptor,
            precomputed_get_own_property,
        )
    }

    pub fn internal_has_property(&self, vm: &Vm, property_key: &PropertyKey) -> ThrowCompletionOr<bool> {
        (self
            .methods()
            .internal_has_property
            .unwrap_or(Object::ordinary_has_property))(self, vm, property_key)
    }

    pub fn internal_get(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        receiver: Value,
        cacheable_metadata: Option<&mut CacheableGetPropertyMetadata>,
        phase: PropertyLookupPhase,
    ) -> ThrowCompletionOr<Value> {
        (self.methods().internal_get.unwrap_or(Object::ordinary_get))(
            self,
            vm,
            property_key,
            receiver,
            cacheable_metadata,
            phase,
        )
    }

    /// Runs [[Get]] on this object as one found in the prototype chain of the lookup that `metadata_for_caller`
    /// belongs to, and fills that metadata only for a hit that an inline cache can keep. An object that forwards its
    /// lookups to another one can then cache them without reading the metadata itself.
    pub fn internal_get_as_prototype_of(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        receiver: Value,
        metadata_for_caller: Option<&mut CacheableGetPropertyMetadata>,
    ) -> ThrowCompletionOr<Value> {
        let mut metadata = CacheableGetPropertyMetadata::default();
        let value = self.internal_get(
            vm,
            property_key,
            receiver,
            Some(&mut metadata),
            PropertyLookupPhase::PrototypeChain,
        )?;
        if let Some(metadata_for_caller) = metadata_for_caller
            && metadata.r#type == CacheableGetPropertyMetadataType::GetPropertyInPrototypeChain
        {
            *metadata_for_caller = metadata;
        }
        Ok(value)
    }

    pub fn internal_set(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        value: Value,
        receiver: Value,
        cacheable_metadata: Option<&mut CacheableSetPropertyMetadata>,
        phase: PropertyLookupPhase,
    ) -> ThrowCompletionOr<SetResult> {
        if property_key.is_number()
            && receiver.is_object()
            && receiver.as_object() == self.as_gc()
            && self.try_set_indexed_property(property_key.as_number(), value)
        {
            return Ok(SetResult::Succeeded);
        }

        (self.methods().internal_set.unwrap_or(Object::ordinary_set))(
            self,
            vm,
            property_key,
            value,
            receiver,
            cacheable_metadata,
            phase,
        )
    }

    pub fn internal_delete(&self, vm: &Vm, property_key: &PropertyKey) -> ThrowCompletionOr<bool> {
        (self.methods().internal_delete.unwrap_or(Object::ordinary_delete))(self, vm, property_key)
    }

    pub fn internal_own_property_keys<'vm>(&self, vm: &'vm Vm) -> ThrowCompletionOr<MarkedVec<'vm, Value>> {
        (self
            .methods()
            .internal_own_property_keys
            .unwrap_or(Object::ordinary_own_property_keys))(self, vm)
    }

    pub fn is_cacheable_for_property_absence(&self) -> bool {
        !self.has_flag(object_flag::HAS_PROPERTIES_BEYOND_SHAPE)
    }

    pub fn set_has_properties_beyond_shape(&self) {
        self.set_flag(object_flag::HAS_PROPERTIES_BEYOND_SHAPE);
    }

    pub fn is_cacheable_for_absence_of(&self, vm: &Vm, property_key: &PropertyKey) -> bool {
        (self.methods().is_cacheable_for_absence_of)(self, vm, property_key)
    }

    pub fn is_cacheable_for_inherited_property(&self) -> bool {
        self.methods()
            .is_cacheable_for_inherited_property
            .is_none_or(|check| check(self))
    }

    pub fn is_cacheable_across_realms(&self) -> bool {
        self.methods().is_cacheable_across_realms
    }

    pub(crate) fn own_property_enumeration_check(&self) -> Option<fn(&Object) -> bool> {
        self.methods().eligible_for_own_property_enumeration_fast_path
    }

    pub fn eligible_for_own_property_enumeration_fast_path(&self) -> bool {
        self.own_property_enumeration_check().is_none_or(|check| check(self))
    }

    /// Whether this object's own string-keyed properties are exactly the properties of its shape, in the shape's
    /// insertion order, with the shape's attributes: no exotic [[GetOwnProperty]] or [[OwnPropertyKeys]] for string
    /// keys, no magical length and no lazily materialized properties.
    pub fn own_string_keyed_properties_are_in_shape(&self) -> bool {
        self.eligible_for_own_property_enumeration_fast_path()
            && !self.is_ecmascript_function_object()
            && !self.has_magical_length_property()
            && !self.has_parameter_map()
    }

    pub fn initialize(&self, vm: &Vm, realm: Gc<Realm>) {
        (self.methods().initialize)(self, vm, realm);
    }

    pub fn error_data(&self) -> Option<&ErrorData> {
        (self.methods().error_data)(self)
    }

    /// Tells the object that script made its identity outlive the references to it: it is held weakly, or has a
    /// private element. An embedder may drop an object of its own while script holds no reference to it and create an
    /// equal one when script asks for it again, which is unobservable only until then.
    pub fn preserve_identity(&self) {
        if let Some(preserve_identity) = self.methods().preserve_identity {
            preserve_identity(self);
        }
    }

    /// Whether the object has an [[ErrorData]] internal slot.
    pub fn has_error_data(&self) -> bool {
        self.error_data().is_some()
    }

    pub fn has_constructor(&self) -> bool {
        (self.methods().has_constructor)(self)
    }

    pub fn is_strict_mode(&self) -> bool {
        (self.methods().is_strict_mode)(self)
    }

    pub fn get_stack_frame_info(&self, vm: &Vm, info: &mut StackFrameInfo) -> ThrowCompletionOr<()> {
        (self.methods().get_stack_frame_info)(self, vm, info)
    }

    #[inline]
    pub fn function_realm(&self) -> Option<Gc<Realm>> {
        // OPTIMIZATION: Calls ask for the realm of ECMAScript functions all the time, which does not need the call
        //               through the method table (see ECMASCRIPT_FUNCTION_OBJECT_METHODS).
        if self.is_ecmascript_function_object() {
            return Some(self.shape().realm());
        }
        (self.methods().function_realm)(self)
    }

    /// See NativeFunctionMethods::ignores_stack_space_limit.
    pub fn ignores_stack_space_limit(&self) -> bool {
        self.native_function_methods()
            .is_some_and(|methods| methods.ignores_stack_space_limit)
    }

    pub fn name_for_call_stack(&self) -> Utf16String {
        (self.methods().name_for_call_stack)(self)
    }

    pub(crate) fn native_function_methods(&self) -> Option<&'static NativeFunctionMethods> {
        self.methods().native_function
    }

    pub(crate) fn internal_call_method(&self) -> Option<InternalCall> {
        self.methods().internal_call
    }

    pub(crate) fn internal_construct_method(&self) -> Option<InternalConstruct> {
        self.methods().internal_construct
    }

    // 10.1 Ordinary Object Internal Methods and Internal Slots, https://tc39.es/ecma262/#sec-ordinary-object-internal-methods-and-internal-slots

    // 10.1.1 [[GetPrototypeOf]] ( ), https://tc39.es/ecma262/#sec-ordinary-object-internal-methods-and-internal-slots-getprototypeof
    pub fn ordinary_get_prototype_of(&self, _vm: &Vm) -> ThrowCompletionOr<Option<Gc<Object>>> {
        // 1. Return O.[[Prototype]].
        Ok(self.prototype())
    }

    // 10.1.2 [[SetPrototypeOf]] ( V ), https://tc39.es/ecma262/#sec-ordinary-object-internal-methods-and-internal-slots-setprototypeof-v
    #[inline]
    pub fn ordinary_set_prototype_of(&self, vm: &Vm, new_prototype: Option<Gc<Object>>) -> ThrowCompletionOr<bool> {
        // 1. Let current be O.[[Prototype]].
        // 2. If SameValue(V, current) is true, return true.
        if self.prototype() == new_prototype {
            return Ok(true);
        }

        // 3. Let extensible be O.[[Extensible]].
        // 4. If extensible is false, return false.
        if !self.extensible() {
            return Ok(false);
        }

        // 5. Let p be V.
        let mut prototype = new_prototype;

        // 6. Let done be false.
        // 7. Repeat, while done is false,
        while let Some(current) = prototype {
            // a. If p is null, set done to true.

            // b. Else if SameValue(p, O) is true, return false.
            if core::ptr::eq(current.as_ptr(), self) {
                return Ok(false);
            }
            // OPTIMIZATION: Every object installed as a prototype has a prototype shape.
            //               Otherwise O cannot occur further up the ordinary chain.
            if !self.shape().is_prototype_shape() {
                break;
            }

            // c. Else,
            // i. If p.[[GetPrototypeOf]] is not the ordinary object internal method defined in 10.1.1, set done to true.
            if !current.has_ordinary_get_prototype_of() {
                break;
            }

            // ii. Else, set p to p.[[Prototype]].
            prototype = current.prototype();
        }

        // 8. Set O.[[Prototype]] to V.
        self.set_prototype(vm, new_prototype);

        // 9. Return true.
        Ok(true)
    }

    // 10.1.3 [[IsExtensible]] ( ), https://tc39.es/ecma262/#sec-ordinary-object-internal-methods-and-internal-slots-isextensible
    pub fn ordinary_is_extensible(&self, _vm: &Vm) -> ThrowCompletionOr<bool> {
        // 1. Return O.[[Extensible]].
        Ok(self.extensible())
    }

    // 10.1.4 [[PreventExtensions]] ( ), https://tc39.es/ecma262/#sec-ordinary-object-internal-methods-and-internal-slots-preventextensions
    pub fn ordinary_prevent_extensions(&self, vm: &Vm) -> ThrowCompletionOr<bool> {
        // 1. Set O.[[Extensible]] to false.
        self.set_non_extensible(vm);

        // 2. Return true.
        Ok(true)
    }

    // 10.1.5 [[GetOwnProperty]] ( P ), https://tc39.es/ecma262/#sec-ordinary-object-internal-methods-and-internal-slots-getownproperty-p
    // 10.1.5.1 OrdinaryGetOwnProperty ( O, P ) https://tc39.es/ecma262/#sec-ordinarygetownproperty
    pub fn ordinary_get_own_property(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
    ) -> ThrowCompletionOr<Option<PropertyDescriptor>> {
        Ok(self.ordinary_get_own_property_with_parts(vm, property_key, WantedAccessorParts::Both))
    }

    /// O.[[GetOwnProperty]](P) for a caller that only reads `parts` of [[Get]] and [[Set]] of the descriptor, so that
    /// the other functions of a native accessor need not be made for it: the descriptor of an ordinary
    /// [[GetOwnProperty]] holds those only if they were made already.
    pub fn internal_get_own_property_with_parts(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        parts: WantedAccessorParts,
    ) -> ThrowCompletionOr<Option<PropertyDescriptor>> {
        if self.methods().internal_get_own_property.is_none() {
            return Ok(self.ordinary_get_own_property_with_parts(vm, property_key, parts));
        }
        self.internal_get_own_property(vm, property_key)
    }

    fn ordinary_get_own_property_with_parts(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        parts: WantedAccessorParts,
    ) -> Option<PropertyDescriptor> {
        // 1. If O does not have an own property with key P, return undefined.
        let Some(storage_entry) = self.storage_get(vm, property_key) else {
            // AD-HOC: Report accesses to unimplemented IDL properties without making them observable to JavaScript.
            if self.is_unimplemented_property(vm, property_key)
                && let Some(on_unimplemented_property_access) = vm.on_unimplemented_property_access()
            {
                on_unimplemented_property_access(vm, self, property_key);
            }
            return None;
        };
        Some(self.descriptor_of_own_property(vm, storage_entry, parts))
    }

    /// Steps 2 to 8 of OrdinaryGetOwnProperty for the own property in `storage_entry`.
    fn descriptor_of_own_property(
        &self,
        vm: &Vm,
        storage_entry: ValueAndAttributes,
        parts: WantedAccessorParts,
    ) -> PropertyDescriptor {
        // 2. Let D be a newly created Property Descriptor with no fields.
        let mut descriptor = PropertyDescriptor::default();

        // 3. Let X be O's own property whose key is P.
        let ValueAndAttributes {
            value,
            attributes,
            property_offset,
        } = storage_entry;

        // 4. If X is a data property, then
        if !value.is_accessor() {
            // a. Set D.[[Value]] to the value of X's [[Value]] attribute.
            descriptor.value = Some(value);

            // b. Set D.[[Writable]] to the value of X's [[Writable]] attribute.
            descriptor.writable = Some(attributes.is_writable());
        }
        // 5. Else,
        else {
            // a. Assert: X is an accessor property.

            // b. Set D.[[Get]] to the value of X's [[Get]] attribute.
            // NB: A caller that reads the functions gets them from an accessor of the property's own.
            let accessor = match property_offset {
                Some(property_offset) if parts != WantedAccessorParts::Neither => {
                    self.own_accessor(vm, property_offset)
                }
                _ => value.as_accessor(),
            };
            descriptor.get = Some(match parts {
                WantedAccessorParts::Both | WantedAccessorParts::Getter => accessor.getter(vm),
                WantedAccessorParts::Setter | WantedAccessorParts::Neither => accessor.getter_if_made(),
            });

            // c. Set D.[[Set]] to the value of X's [[Set]] attribute.
            descriptor.set = Some(match parts {
                WantedAccessorParts::Both | WantedAccessorParts::Setter => accessor.setter(vm),
                WantedAccessorParts::Getter | WantedAccessorParts::Neither => accessor.setter_if_made(),
            });
        }

        // 6. Set D.[[Enumerable]] to the value of X's [[Enumerable]] attribute.
        descriptor.enumerable = Some(attributes.is_enumerable());

        // 7. Set D.[[Configurable]] to the value of X's [[Configurable]] attribute.
        descriptor.configurable = Some(attributes.is_configurable());

        // Non-standard: Add the property offset to the descriptor. This is used to populate CacheablePropertyMetadata.
        descriptor.property_offset = property_offset;

        // 8. Return D.
        descriptor
    }

    /// OrdinaryDefineOwnProperty after can_define_own_property_in_storage().
    /// None if we would need to make an accessor function. A false result
    /// leaves the object unchanged.
    #[inline]
    pub(crate) fn try_define_own_property_in_storage(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        descriptor: &mut PropertyDescriptor,
    ) -> Option<bool> {
        debug_assert!(self.can_define_own_property_in_storage(property_key));
        let Some(current) = self.stored_property(property_key) else {
            // ValidateAndApplyPropertyDescriptor, step 2.
            if !self.extensible() {
                return Some(false);
            }
            add_property_from_descriptor(vm, self, property_key, descriptor);
            return Some(true);
        };

        // A data property keeps its kind and attributes. A frozen value
        // must stay the same (step 5.e.ii), otherwise we can write directly.
        if let Some(value) = descriptor.value
            && !value.is_accessor()
            && !current.value.is_accessor()
            && descriptor
                .writable
                .is_none_or(|writable| writable == current.attributes.is_writable())
            && descriptor
                .enumerable
                .is_none_or(|enumerable| enumerable == current.attributes.is_enumerable())
            && descriptor
                .configurable
                .is_none_or(|configurable| configurable == current.attributes.is_configurable())
        {
            if !current.attributes.is_writable() && !current.attributes.is_configurable() {
                if !same_value(value, current.value) {
                    return Some(false);
                }
            } else if let Some(offset) = current.property_offset {
                self.replace_direct(vm, offset, value);
            } else {
                self.indexed_put(property_key.as_number(), value, current.attributes);
            }
            descriptor.property_offset = current.property_offset;
            return Some(true);
        }
        if current.value.is_accessor() && current.value.as_accessor().has_unmade_functions() {
            return None;
        }
        let current = self.descriptor_of_own_property(vm, current, WantedAccessorParts::Neither);
        Some(validate_and_apply_property_descriptor(
            vm,
            Some(self),
            property_key,
            self.extensible(),
            descriptor,
            &Some(current),
        ))
    }

    // 10.1.6 [[DefineOwnProperty]] ( P, Desc ), https://tc39.es/ecma262/#sec-ordinary-object-internal-methods-and-internal-slots-defineownproperty-p-desc
    // 10.1.6.1 OrdinaryDefineOwnProperty ( O, P, Desc ), https://tc39.es/ecma262/#sec-ordinarydefineownproperty
    pub fn ordinary_define_own_property(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        property_descriptor: &mut PropertyDescriptor,
        precomputed_get_own_property: Option<&Option<PropertyDescriptor>>,
    ) -> ThrowCompletionOr<bool> {
        if precomputed_get_own_property.is_none()
            && self.can_define_own_property_in_storage(property_key)
            && let Some(result) = self.try_define_own_property_in_storage(vm, property_key, property_descriptor)
        {
            return Ok(result);
        }

        // 1. Let current be ? O.[[GetOwnProperty]](P).
        let current = match precomputed_get_own_property {
            Some(precomputed_get_own_property) => *precomputed_get_own_property,
            None => self.internal_get_own_property(vm, property_key)?,
        };

        // 2. Let extensible be ? IsExtensible(O).
        let extensible = self.is_extensible(vm)?;

        // 3. Return ValidateAndApplyPropertyDescriptor(O, P, extensible, Desc, current).
        Ok(validate_and_apply_property_descriptor(
            vm,
            Some(self),
            property_key,
            extensible,
            property_descriptor,
            &current,
        ))
    }

    // 10.1.7 [[HasProperty]] ( P ), https://tc39.es/ecma262/#sec-ordinary-object-internal-methods-and-internal-slots-hasproperty-p
    // 10.1.7.1 OrdinaryHasProperty ( O, P ), https://tc39.es/ecma262/#sec-ordinaryhasproperty
    pub fn ordinary_has_property(&self, vm: &Vm, property_key: &PropertyKey) -> ThrowCompletionOr<bool> {
        let mut object = self.as_gc();
        loop {
            // 1. Let hasOwn be ? O.[[GetOwnProperty]](P).
            // 2. If hasOwn is not undefined, return true.
            if object.has_own_property(vm, property_key)? {
                return Ok(true);
            }

            // 3. Let parent be ? O.[[GetPrototypeOf]]().
            let parent = object.internal_get_prototype_of(vm)?;

            // 4. If parent is not null, then
            let Some(parent) = parent else {
                // 5. Return false.
                return Ok(false);
            };

            // a. Return ? parent.[[HasProperty]](P).
            // NB: A parent whose [[HasProperty]] is this one is checked in the same loop, so that a deep prototype
            //     chain doesn't overflow the native stack.
            if parent.methods().internal_has_property.is_none() {
                object = parent;
                continue;
            }
            // AD-HOC: Avoid a native stack overflow when walking a pathologically-deep prototype chain.
            if vm.did_reach_stack_space_limit() {
                return vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
            }
            return parent.internal_has_property(vm, property_key);
        }
    }

    // 10.1.8 [[Get]] ( P, Receiver ), https://tc39.es/ecma262/#sec-ordinary-object-internal-methods-and-internal-slots-get-p-receiver
    // 10.1.8.1 OrdinaryGet ( O, P, Receiver ), https://tc39.es/ecma262/#sec-ordinaryget
    pub fn ordinary_get(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        receiver: Value,
        mut cacheable_metadata: Option<&mut CacheableGetPropertyMetadata>,
        mut phase: PropertyLookupPhase,
    ) -> ThrowCompletionOr<Value> {
        assert!(!receiver.is_empty());

        let mut object = self.as_gc();
        let descriptor = loop {
            // 1. Let desc be ? O.[[GetOwnProperty]](P).
            if let Some(descriptor) =
                object.internal_get_own_property_with_parts(vm, property_key, WantedAccessorParts::Getter)?
            {
                break descriptor;
            }

            // 2. If desc is undefined, then
            // a. Let parent be ? O.[[GetPrototypeOf]]().
            let parent = object.internal_get_prototype_of(vm)?;

            // b. If parent is null, return undefined.
            let Some(parent) = parent else {
                if let Some(cacheable_metadata) = cacheable_metadata
                    && cacheable_metadata.property_absence_is_cacheable
                {
                    cacheable_metadata.r#type = CacheableGetPropertyMetadataType::GetMissingProperty;
                }
                return Ok(Value::UNDEFINED);
            };

            // c. Return ? parent.[[Get]](P, Receiver).
            if let Some(cacheable_metadata) = cacheable_metadata.as_deref_mut()
                && !parent.is_cacheable_for_absence_of(vm, property_key)
            {
                cacheable_metadata.property_absence_is_cacheable = false;
            }
            // NB: An object whose own lookup can start answering for a name at any time cannot vouch for a
            //     result found further up the prototype chain.
            if cacheable_metadata.is_some() && !object.is_cacheable_for_inherited_property() {
                cacheable_metadata = None;
            }
            phase = PropertyLookupPhase::PrototypeChain;
            // Keep walking ordinary prototypes here. An exotic [[GetPrototypeOf]] can introduce a
            // cycle, so leave the stack check in place at that boundary as well as for exotic [[Get]].
            if parent.methods().internal_get.is_none() && parent.has_ordinary_get_prototype_of() {
                object = parent;
                continue;
            }
            if vm.did_reach_stack_space_limit() {
                return vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
            }
            return parent.internal_get(vm, property_key, receiver, cacheable_metadata, phase);
        };

        let allow_cached_accessors = cacheable_metadata
            .as_ref()
            .is_some_and(|metadata| metadata.allow_cached_accessors);
        let receiver_values_are_cacheable = cacheable_metadata
            .as_ref()
            .is_some_and(|metadata| metadata.receiver_values_are_cacheable);
        // NB: With `in_receiver`, the property is one of the receiver, while the value was found in the prototype
        //     chain.
        let mut update_inline_cache = |property_offset: u32, in_receiver: bool| {
            // Non-standard: If the caller has requested cacheable metadata and the property is an own property, fill it in.
            let Some(cacheable_metadata) = cacheable_metadata.as_deref_mut() else {
                return;
            };
            match phase {
                PropertyLookupPhase::OwnProperty => {
                    *cacheable_metadata = CacheableGetPropertyMetadata {
                        r#type: CacheableGetPropertyMetadataType::GetOwnProperty,
                        property_offset: Some(property_offset),
                        prototype: None,
                        ..Default::default()
                    };
                }
                PropertyLookupPhase::PrototypeChain => {
                    assert!(object.shape().is_prototype_shape());
                    assert!(
                        object
                            .shape()
                            .prototype_chain_validity()
                            .expect("a prototype shape has a validity")
                            .is_valid()
                    );
                    *cacheable_metadata = CacheableGetPropertyMetadata {
                        r#type: CacheableGetPropertyMetadataType::GetPropertyInPrototypeChain,
                        property_offset: Some(property_offset),
                        prototype: (!in_receiver).then_some(object),
                        ..Default::default()
                    };
                }
            }
        };

        // 3. If IsDataDescriptor(desc) is true, return desc.[[Value]].
        if descriptor.is_data_descriptor() {
            if let Some(property_offset) = descriptor.property_offset {
                update_inline_cache(property_offset, false);
            }
            return Ok(descriptor
                .value
                .expect("a data descriptor of an own property has a value"));
        }

        // 4. Assert: IsAccessorDescriptor(desc) is true.
        assert!(descriptor.is_accessor_descriptor());

        // 5. Let getter be desc.[[Get]].
        let getter = descriptor
            .get
            .expect("an accessor descriptor of an own property has a getter");

        // 6. If getter is undefined, return undefined.
        let Some(getter) = getter else {
            return Ok(Value::UNDEFINED);
        };

        let mut accessor = None;
        let mut cache_object = None;
        if let Some(property_offset) = descriptor.property_offset {
            let value = object.get_direct(property_offset);
            if value.is_accessor() {
                let holder_accessor = value.as_accessor();
                accessor = Some(holder_accessor);
                let can_cache = receiver.is_object()
                    && (holder_accessor.cache_on_receiver()
                        || receiver.as_object() == object
                        || receiver.as_object().prototype() == Some(object));
                if can_cache {
                    cache_object = Some(if holder_accessor.cache_on_receiver() {
                        receiver.as_object()
                    } else {
                        object
                    });
                }
                if let Some(cached_value_key) = holder_accessor.cached_value_key()
                    && let Some(cache_object) = cache_object
                    && let Some(cached_value) = cache_object.get_engine_private_property(cached_value_key)
                {
                    let cached_value_offset = cached_value
                        .property_offset
                        .expect("an engine private property is a named property");
                    // NB: A value cached on the holder is a data property of the holder, which a cache entry can load.
                    //     One cached on the receiver is a property of the receiver, which an entry for the shape of
                    //     the receiver can load while the prototype chain keeps the accessor: a change of the chain
                    //     invalidates its validity, and so does a replacement of the accessor, once something
                    //     watches its slot.
                    if allow_cached_accessors && cache_object == object {
                        update_inline_cache(cached_value_offset, false);
                    } else if receiver_values_are_cacheable
                        && phase == PropertyLookupPhase::PrototypeChain
                        && object
                            .shape()
                            .watch_slot_for_replacements(vm, property_offset)
                            .is_some()
                    {
                        update_inline_cache(cached_value_offset, true);
                    }
                    return Ok(cached_value.value);
                }
            }

            // NB: No cache entry may lead to the getter of an accessor with a cached value key, whose value a hit
            //     would then neither use nor store.
            if accessor.is_none_or(|accessor| accessor.cached_value_key().is_none()) {
                update_inline_cache(property_offset, false);
            }
        }

        // 7. Return ? Call(getter, Receiver).
        let result = call_function_object(vm, getter, accessor_this_value(&getter, receiver), &[])?;

        if let Some(accessor) = accessor
            && let Some(cache_object) = cache_object
            && let Some(cached_value_key) = accessor.cached_value_key()
        {
            let property = object.storage_get(vm, property_key);
            if property.is_some_and(|property| property.value.is_accessor() && property.value.as_accessor() == accessor)
            {
                cache_object.set_engine_private_property(vm, cached_value_key, result);
            }
        }

        Ok(result)
    }

    // 10.1.9 [[Set]] ( P, V, Receiver ), https://tc39.es/ecma262/#sec-ordinary-object-internal-methods-and-internal-slots-set-p-v-receiver
    // 10.1.9.1 OrdinarySet ( O, P, V, Receiver ), https://tc39.es/ecma262/#sec-ordinaryset
    pub fn ordinary_set(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        value: Value,
        receiver: Value,
        cacheable_metadata: Option<&mut CacheableSetPropertyMetadata>,
        phase: PropertyLookupPhase,
    ) -> ThrowCompletionOr<SetResult> {
        assert!(!value.is_empty());
        assert!(!receiver.is_empty());

        // 2. Let ownDesc be ? O.[[GetOwnProperty]](P).
        let own_descriptor =
            self.internal_get_own_property_with_parts(vm, property_key, WantedAccessorParts::Setter)?;

        // OPTIMIZATION: Walk the prototype chain without recursing through [[Set]], so a property new to O is added without
        //               asking O for P again.
        if own_descriptor.is_none() && receiver.is_object() && receiver.as_object() == self.as_gc() {
            return self.set_through_prototype_chain(vm, property_key, value, cacheable_metadata);
        }

        // 3. Return ? OrdinarySetWithOwnDescriptor(O, P, V, Receiver, ownDesc).
        self.ordinary_set_with_own_descriptor(
            vm,
            property_key,
            value,
            receiver,
            own_descriptor,
            cacheable_metadata,
            phase,
        )
    }

    fn set_through_prototype_chain(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        value: Value,
        cacheable_metadata: Option<&mut CacheableSetPropertyMetadata>,
    ) -> ThrowCompletionOr<SetResult> {
        let this_value = Value::from_object(self.as_gc());
        let mut prototype = self.internal_get_prototype_of(vm)?;
        while let Some(current) = prototype {
            if !current.is_cacheable_for_absence_of(vm, property_key) {
                return current.internal_set(
                    vm,
                    property_key,
                    value,
                    this_value,
                    cacheable_metadata,
                    PropertyLookupPhase::PrototypeChain,
                );
            }

            let prototype_descriptor =
                current.internal_get_own_property_with_parts(vm, property_key, WantedAccessorParts::Setter)?;
            if prototype_descriptor.is_some() {
                return current.ordinary_set_with_own_descriptor(
                    vm,
                    property_key,
                    value,
                    this_value,
                    prototype_descriptor,
                    cacheable_metadata,
                    PropertyLookupPhase::PrototypeChain,
                );
            }
            prototype = current.internal_get_prototype_of(vm)?;
        }

        create_data_property_for_set(vm, self, property_key, value, cacheable_metadata)
    }

    // 10.1.9.2 OrdinarySetWithOwnDescriptor ( O, P, V, Receiver, ownDesc ), https://tc39.es/ecma262/#sec-ordinarysetwithowndescriptor
    #[allow(clippy::too_many_arguments)]
    pub fn ordinary_set_with_own_descriptor(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        value: Value,
        receiver: Value,
        own_descriptor: Option<PropertyDescriptor>,
        cacheable_metadata: Option<&mut CacheableSetPropertyMetadata>,
        phase: PropertyLookupPhase,
    ) -> ThrowCompletionOr<SetResult> {
        assert!(!value.is_empty());
        assert!(!receiver.is_empty());

        let own_descriptor_was_undefined = own_descriptor.is_none();

        // 1. If ownDesc is undefined, then
        let own_descriptor = match own_descriptor {
            Some(own_descriptor) => own_descriptor,
            None => {
                // a. Let parent be ? O.[[GetPrototypeOf]]().
                let parent = self.internal_get_prototype_of(vm)?;

                // b. If parent is not null, then
                if let Some(parent) = parent {
                    // i. Return ? parent.[[Set]](P, V, Receiver).
                    // AD-HOC: Avoid a native stack overflow when walking a pathologically-deep prototype chain.
                    if vm.did_reach_stack_space_limit() {
                        return vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
                    }
                    return parent.internal_set(
                        vm,
                        property_key,
                        value,
                        receiver,
                        cacheable_metadata,
                        PropertyLookupPhase::PrototypeChain,
                    );
                }
                // c. Else,
                // i. Set ownDesc to the PropertyDescriptor { [[Value]]: undefined, [[Writable]]: true, [[Enumerable]]: true, [[Configurable]]: true }.
                PropertyDescriptor {
                    value: Some(Value::UNDEFINED),
                    writable: Some(true),
                    enumerable: Some(true),
                    configurable: Some(true),
                    ..Default::default()
                }
            }
        };

        let update_inline_cache_for_property_change =
            |cacheable_metadata: Option<&mut CacheableSetPropertyMetadata>, writes_data_property: bool| {
                // Non-standard: If the caller has requested cacheable metadata and the property is an own property, fill it in.
                let (Some(cacheable_metadata), Some(property_offset)) =
                    (cacheable_metadata, own_descriptor.property_offset)
                else {
                    return;
                };
                match phase {
                    PropertyLookupPhase::OwnProperty => {
                        // NB: Caches may only write to the slots of a global object that may have been assigned
                        //     already, since the runtime notes assignments to them (see `replace_direct()`).
                        if writes_data_property
                            && self.has_global_object_flag()
                            && !crate::jit::dependencies::global_object_slot_may_have_been_assigned(
                                vm,
                                self,
                                property_offset,
                            )
                        {
                            return;
                        }
                        // NB: Caches write to slots without telling what relies on their values, so nothing may rely
                        //     on the value of a slot of a prototype once a cache may write to it.
                        if writes_data_property {
                            self.shape().note_slot_written_by_caches(vm, property_offset);
                        }
                        *cacheable_metadata = CacheableSetPropertyMetadata {
                            r#type: CacheableSetPropertyMetadataType::ChangeOwnProperty,
                            property_offset: Some(property_offset),
                            prototype: None,
                            writes_data_property,
                        };
                    }
                    PropertyLookupPhase::PrototypeChain => {
                        assert!(self.shape().is_prototype_shape());
                        assert!(
                            self.shape()
                                .prototype_chain_validity()
                                .expect("a prototype shape has a validity")
                                .is_valid()
                        );
                        *cacheable_metadata = CacheableSetPropertyMetadata {
                            r#type: CacheableSetPropertyMetadataType::ChangePropertyInPrototypeChain,
                            property_offset: Some(property_offset),
                            prototype: Some(self.as_gc()),
                            writes_data_property,
                        };
                    }
                }
            };

        // 2. If IsDataDescriptor(ownDesc) is true, then
        if own_descriptor.is_data_descriptor() {
            // a. If ownDesc.[[Writable]] is false, return false.
            if !own_descriptor
                .writable
                .expect("a data descriptor of an own property is complete")
            {
                return Ok(SetResult::RefusedForReadOnlyProperty);
            }

            // b. If Receiver is not an Object, return false.
            if !receiver.is_object() {
                return Ok(SetResult::Refused);
            }

            let mut receiver_object = receiver.as_object();
            // OPTIMIZATION: A proxy that forwards both [[GetOwnProperty]] and [[DefineOwnProperty]] to O
            //               can reuse the descriptor we just read. The property is a writable data property,
            //               so there is no setter that needs the original receiver.
            if !own_descriptor_was_undefined
                && receiver_object != self.as_gc()
                && let Some(proxy) = receiver_object.downcast::<ProxyObject>()
                && self.can_define_own_property_in_storage(property_key)
                && proxy.forwards_property_definition_to(vm, self.as_gc())
            {
                receiver_object = self.as_gc();
            }

            // c. Let existingDescriptor be ? Receiver.[[GetOwnProperty]](P).
            // OPTIMIZATION: If we were called with an ownDescriptor, and receiver == this, don't do [[GetOwnProperty]] again.
            let existing_descriptor = if !own_descriptor_was_undefined && receiver_object == self.as_gc() {
                Some(own_descriptor)
            } else {
                receiver_object.internal_get_own_property(vm, property_key)?
            };

            // d. If existingDescriptor is not undefined, then
            if let Some(existing) = existing_descriptor {
                // i. If IsAccessorDescriptor(existingDescriptor) is true, return false.
                if existing.is_accessor_descriptor() {
                    return Ok(SetResult::Refused);
                }

                // ii. If existingDescriptor.[[Writable]] is false, return false.
                if !existing
                    .writable
                    .expect("a data descriptor of an own property is complete")
                {
                    return Ok(SetResult::RefusedForReadOnlyProperty);
                }

                // NOTE: We don't cache non-setter properties in the prototype chain, as that's a weird
                //       use-case, and doesn't seem like something in need of optimization.
                if phase == PropertyLookupPhase::OwnProperty {
                    update_inline_cache_for_property_change(cacheable_metadata, true);
                }

                // OPTIMIZATION: We just found a writable data property on the receiver. With the ordinary
                //               internal methods, defining only its value writes the same slot and leaves the
                //               attributes alone. Use the offset we already have instead of looking it up again.
                if let Some(offset) = existing.property_offset
                    && !receiver_object.has_static_placeholders()
                    && !receiver_object.has_unimplemented_properties()
                    && receiver_object.has_ordinary_property_methods()
                    && !value.is_accessor()
                {
                    receiver_object.replace_direct(vm, offset, value);
                    return Ok(SetResult::Succeeded);
                }

                // iii. Let valueDesc be the PropertyDescriptor { [[Value]]: V }.
                let mut value_descriptor = PropertyDescriptor {
                    value: Some(value),
                    ..Default::default()
                };

                // iv. Return ? Receiver.[[DefineOwnProperty]](P, valueDesc).
                return receiver_object
                    .internal_define_own_property(vm, property_key, &mut value_descriptor, Some(&existing_descriptor))
                    .map(SetResult::from);
            }
            // e. Else,
            else {
                // i. Assert: Receiver does not currently have a property P.
                assert!(!receiver_object.storage_has(property_key));

                // ii. Return ? CreateDataProperty(Receiver, P, V).
                return create_data_property_for_set(vm, &receiver_object, property_key, value, cacheable_metadata);
            }
        }

        // 3. Assert: IsAccessorDescriptor(ownDesc) is true.
        assert!(own_descriptor.is_accessor_descriptor());

        // 4. Let setter be ownDesc.[[Set]].
        let setter = own_descriptor
            .set
            .expect("an accessor descriptor of an own property has a setter");

        // 5. If setter is undefined, return false.
        let Some(setter) = setter else {
            return Ok(SetResult::RefusedForGetterOnlyProperty);
        };

        update_inline_cache_for_property_change(cacheable_metadata, false);

        // 6. Perform ? Call(setter, Receiver, « V »).
        call_function_object(vm, setter, accessor_this_value(&setter, receiver), &[value])?;

        // 7. Return true.
        Ok(SetResult::Succeeded)
    }

    // 10.1.10 [[Delete]] ( P ), https://tc39.es/ecma262/#sec-ordinary-object-internal-methods-and-internal-slots-delete-p
    // 10.1.10.1 OrdinaryDelete ( O, P ), https://tc39.es/ecma262/#sec-ordinarydelete
    pub fn ordinary_delete(&self, vm: &Vm, property_key: &PropertyKey) -> ThrowCompletionOr<bool> {
        // 1. Let desc be ? O.[[GetOwnProperty]](P).
        let descriptor = self.internal_get_own_property_with_parts(vm, property_key, WantedAccessorParts::Neither)?;

        // 2. If desc is undefined, return true.
        let Some(descriptor) = descriptor else {
            return Ok(true);
        };

        // 3. If desc.[[Configurable]] is true, then
        if descriptor
            .configurable
            .expect("a property descriptor of an own property is complete")
        {
            // a. Remove the own property with name P from O.
            self.storage_delete(vm, property_key);

            // b. Return true.
            return Ok(true);
        }

        // 4. Return false.
        Ok(false)
    }

    // 10.1.11 [[OwnPropertyKeys]] ( ), https://tc39.es/ecma262/#sec-ordinary-object-internal-methods-and-internal-slots-ownpropertykeys
    pub fn ordinary_own_property_keys<'vm>(&self, vm: &'vm Vm) -> ThrowCompletionOr<MarkedVec<'vm, Value>> {
        // 1. Let keys be a new empty List.
        let keys = MarkedVec::with_capacity(
            vm,
            self.indexed_real_size()
                + self.shape().property_count() as usize
                + usize::from(self.has_magical_length_property()),
        );

        // 2. For each own property key P of O such that P is an array index, in ascending numeric index order, do
        self.for_each_indexed_property(|index, _| {
            // a. Add P as the last element of keys.
            keys.push(PropertyKey::from(index).to_value(vm));
        });

        // 3. For each own property key P of O such that Type(P) is String and P is not an array index, in ascending chronological order of property creation, do
        //     a. Add P as the last element of keys.
        // 4. For each own property key P of O such that Type(P) is Symbol, in ascending chronological order of property creation, do
        //     a. Add P as the last element of keys.
        // NB: An array's first string property is its unstored length.
        if self.has_magical_length_property() {
            keys.push(NAMES.length.to_value(vm));
        }
        self.push_named_property_keys(vm, &keys);

        // 5. Return keys.
        Ok(keys)
    }

    /// Appends the keys of the properties in the shape to `keys`: first the strings, then the symbols, both in the
    /// order in which the properties were created. Private names are left out.
    pub(crate) fn push_named_property_keys(&self, vm: &Vm, keys: &MarkedVec<Value>) {
        // The keys are copied out first, since turning them into values allocates.
        let string_keys = MarkedVec::new(vm);
        let symbol_keys = MarkedVec::new(vm);
        self.shape().for_each_property_in_insertion_order(|property_key, _| {
            if property_key.is_string() {
                string_keys.push(property_key.clone());
            } else if property_key.is_symbol() && !property_key.is_private() {
                symbol_keys.push(property_key.clone());
            }
            ControlFlow::Continue(())
        });

        for index in 0..string_keys.len() {
            let property_key: PropertyKey = string_keys.get(index).expect("the index is in bounds");
            keys.push(property_key.to_value(vm));
        }

        for index in 0..symbol_keys.len() {
            let property_key: PropertyKey = symbol_keys.get(index).expect("the index is in bounds");
            keys.push(property_key.to_value(vm));
        }
    }

    // 10.4.7.2 SetImmutablePrototype ( O, V ), https://tc39.es/ecma262/#sec-set-immutable-prototype
    pub fn set_immutable_prototype(&self, vm: &Vm, prototype: Option<Gc<Object>>) -> ThrowCompletionOr<bool> {
        // 1. Let current be ? O.[[GetPrototypeOf]]().
        let current = self.internal_get_prototype_of(vm)?;

        // 2. If SameValue(V, current) is true, return true.
        // 3. Return false.
        Ok(prototype == current)
    }

    // Implementation-specific storage abstractions

    /// The slot as stored, without initializing static properties.
    #[inline(always)]
    pub(crate) fn stored_property(&self, property_key: &PropertyKey) -> Option<ValueAndAttributes> {
        self.read_property_slot(property_key, None)
    }

    pub fn storage_get(&self, vm: &Vm, property_key: &PropertyKey) -> Option<ValueAndAttributes> {
        self.read_property_slot(property_key, Some(vm))
    }

    /// Passing a VM permits initialization of a lazy named slot.
    #[inline(always)]
    fn read_property_slot(&self, property_key: &PropertyKey, vm: Option<&Vm>) -> Option<ValueAndAttributes> {
        if property_key.is_number() {
            return self.indexed_get(property_key.as_number());
        }

        let metadata = self.shape().lookup(property_key)?;

        let mut value = self.get_direct(metadata.offset);
        if let Some(vm) = vm
            && self.has_static_placeholders()
            && is_static_placeholder(value)
        {
            value = self.make_static_property(vm, property_key, metadata.offset);
        }

        Some(ValueAndAttributes {
            value,
            attributes: metadata.attributes,
            property_offset: Some(metadata.offset),
        })
    }

    /// Gives this object, which has no properties yet, those that it has in every realm: the ones of `table`, in their
    /// order.
    ///
    /// The caller gives the properties that the table leaves to it (see StaticPropertyValue::Filled) their values.
    pub fn define_static_properties(&self, vm: &Vm, table: &'static StaticPropertyTable) {
        debug_assert!(!table.has_conditions());
        assert!(!self.is_ecmascript_function_object() && self.extensible());
        let old_shape = self.shape();
        assert!(old_shape.property_count() == 0, "the object has properties already");

        let placeholder = Value::from_accessor(NativeAccessor::static_placeholder(vm).upcast());
        let shape = old_shape.create_static_transition(vm, table, self.has_global_object_flag());

        // NB: Nothing below allocates anything but storage until the object has its new shape, so no collection sees
        //     the slots with the old one.
        self.ensure_named_storage_capacity(table.len());
        let slots = self.named_properties.get();
        for (index, property) in table.properties().iter().enumerate() {
            // SAFETY: The storage has room for every property of the table.
            unsafe {
                slots
                    .add(index)
                    .write(property.immediate_value().unwrap_or(placeholder));
            }
        }
        // SAFETY: As above, and the storage is that of a live cell of this thread.
        unsafe { value_storage::remember_range(slots, table.properties().len()) };
        self.shape.set(shape);
        self.set_has_static_placeholders();
    }

    /// Makes the value of a property that this object has from a static property table, which nothing has looked up
    /// yet, and puts it in the slot of the property in place of the placeholder.
    #[cold]
    #[inline(never)]
    fn make_static_property(&self, vm: &Vm, property_key: &PropertyKey, offset: u32) -> Value {
        let realm = self.shape().realm();
        let table = self
            .shape()
            .static_table()
            .expect("the object got the property from a table");
        let property = table
            .property_of_value(property_key)
            .expect("the table has the property");
        let own_key = property.key().property_key(vm);
        let property_key = &own_key;
        let value = match table.value_of(property) {
            StaticPropertyValue::String(string) => {
                Value::from_string(PrimitiveString::create_from_ascii(vm, string.as_bytes()))
            }
            StaticPropertyValue::Method {
                function,
                length,
                builtin,
            } => Value::from_object(RawNativeFunction::create(
                vm,
                function,
                length,
                property_key,
                Some(realm),
                None,
                builtin,
            )),
            StaticPropertyValue::JavaScriptMethod { source, length } => {
                let shared_data = function_of_builtin_file(vm, source, property_key.as_string());
                Value::from_object(NativeJavaScriptBackedFunction::create(
                    vm,
                    realm,
                    shared_data,
                    property_key,
                    length,
                ))
            }
            StaticPropertyValue::Accessor(functions) if property_key.is_string() => {
                let record = vm.native_accessor_records().index_of(property_key, functions);
                Value::from_accessor(NativeAccessor::shared(vm, record, self.has_global_object_flag()).upcast())
            }
            // NB: A shared accessor needs a string key (see define_native_accessor_with_functions()).
            StaticPropertyValue::Accessor(functions) => {
                let getter = functions.make_function(vm, realm, property_key, AccessorPart::Getter);
                let setter = functions.make_function(vm, realm, property_key, AccessorPart::Setter);
                Value::from_accessor(Accessor::create(vm, getter, setter, None))
            }
            StaticPropertyValue::Intrinsic(make) => make(vm, realm),
            StaticPropertyValue::Filled
            | StaticPropertyValue::Undefined
            | StaticPropertyValue::Number(_)
            | StaticPropertyValue::Alias(_) => unreachable!("a lookup makes no such value"),
        };
        // NB: Making an intrinsic makes others, which may have looked this one up themselves.
        let current = self.get_direct(offset);
        if !is_static_placeholder(current) {
            return current;
        }
        self.initialize_direct(offset, value);
        if table.has_aliases() {
            for other in table.properties() {
                if !other.shares_value_with(property) {
                    continue;
                }
                // NB: Script may have changed or deleted the property, or defined it again, since.
                if let Some(metadata) = self.shape().lookup(&other.key().property_key(vm))
                    && is_static_placeholder(self.get_direct(metadata.offset))
                {
                    self.initialize_direct(metadata.offset, value);
                }
            }
        }
        value
    }

    /// storage_get() for a symbol key of a private name, which is never in a static property table.
    fn storage_get_symbol(&self, property_key: &PropertyKey) -> Option<ValueAndAttributes> {
        assert!(property_key.is_private());
        self.stored_property(property_key)
    }

    #[inline]
    pub fn storage_has(&self, property_key: &PropertyKey) -> bool {
        if property_key.is_number() {
            return self.indexed_has(property_key.as_number());
        }
        self.shape().lookup(property_key).is_some()
    }

    pub fn storage_set(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        value_and_attributes: ValueAndAttributes,
    ) -> Option<u32> {
        let ValueAndAttributes { value, attributes, .. } = value_and_attributes;
        let attributes = attributes_for(value, attributes);

        if property_key.is_number() {
            self.indexed_put(property_key.as_number(), value, attributes);
            return None;
        }

        // NB: Setting a lazy property of a function must find it.
        if self.is_ecmascript_function_object() && (*property_key == NAMES.length || *property_key == NAMES.name) {
            cast_ref::<Object, EcmascriptFunctionObject>(self).reify_length_and_name(vm);
        }

        let Some(mut metadata) = self.shape().lookup(property_key) else {
            return self.storage_add(vm, property_key, value_and_attributes);
        };

        if attributes != metadata.attributes {
            let shape = self.shape();
            if !shape.is_dictionary()
                && let Some(target) = shape.create_configure_transition(vm, property_key, attributes)
            {
                self.shape.set(target);
            } else {
                if !shape.is_dictionary() {
                    // NB: Making the lazy properties of a function moves its other properties.
                    self.reify_lazy_function_properties(vm);
                    self.shape.set(self.shape().create_dictionary_transition(vm));
                    metadata = self.shape().lookup(property_key).expect("the object has the property");
                }
                self.dictionary_shape_to_change_in_place(vm)
                    .set_property_attributes_without_transition(vm, property_key, attributes);
            }
        }

        self.replace_direct(vm, metadata.offset, value);
        Some(metadata.offset)
    }

    pub fn storage_add(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        value_and_attributes: ValueAndAttributes,
    ) -> Option<u32> {
        debug_assert!(!self.storage_has(property_key));
        if property_key.is_number() {
            let ValueAndAttributes { value, attributes, .. } = value_and_attributes;
            self.indexed_put(property_key.as_number(), value, attributes_for(value, attributes));
            return None;
        }

        if !self.shape().is_dictionary()
            && self.shape().property_count() >= MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY
        {
            // NB: Functions with lazy properties have shapes of their own, which are never dictionaries.
            self.reify_lazy_function_properties(vm);
            self.shape.set(self.shape().create_dictionary_transition(vm));
        }
        Some(self.add_property_to_shape_of_any_size(vm, property_key, value_and_attributes))
    }

    /// storage_add() for a name or a symbol, without a limit to the size of shapes that are no dictionaries.
    #[inline(always)]
    pub(crate) fn add_property_to_shape_of_any_size(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        value_and_attributes: ValueAndAttributes,
    ) -> u32 {
        let ValueAndAttributes { value, attributes, .. } = value_and_attributes;
        let attributes = attributes_for(value, attributes);
        let shape = self.shape();
        if shape.is_dictionary() {
            self.dictionary_shape_to_change_in_place(vm)
                .add_property_without_transition(vm, property_key, attributes);
        } else {
            self.shape
                .set(shape.create_put_transition(vm, property_key, attributes));
        }
        let count = self.shape().property_count();
        self.ensure_named_storage_capacity(count);
        let new_offset = count - 1;
        self.initialize_direct(new_offset, value);
        new_offset
    }

    pub fn storage_delete(&self, vm: &Vm, property_key: &PropertyKey) {
        if property_key.is_number() {
            self.indexed_delete(property_key.as_number());
            return;
        }

        // NB: Functions with lazy properties have shapes of their own, which no deletion leads to.
        self.reify_lazy_function_properties(vm);

        let metadata = self.shape().lookup(property_key).expect("the object has the property");

        // NB: Removing a property can also move later properties into earlier slots.
        if self.has_global_object_flag() {
            crate::jit::dependencies::note_global_object_slot_assignments(
                vm,
                self,
                metadata.offset..self.shape().property_count(),
            );
        }

        let shape = self.shape();
        let last = shape.property_count() - 1;
        if !shape.is_dictionary()
            && let Some(target) = shape.create_delete_transition(vm, metadata.offset)
        {
            self.shape.set(target);
            // Shared shapes keep their slots in insertion order.
            let remaining = last - metadata.offset;
            if remaining > 0 {
                assert!(last < self.named_storage_capacity());
                let slot = self.named_properties.get().wrapping_add(metadata.offset as usize);
                // SAFETY: Both ranges lie within the named storage, whose capacity was checked above.
                unsafe {
                    core::ptr::copy(slot.add(1), slot, remaining as usize);
                    value_storage::remember_range(slot, remaining as usize);
                }
            }
        } else {
            if !shape.is_dictionary() {
                self.shape.set(shape.create_dictionary_transition(vm));
            }
            self.dictionary_shape_to_change_in_place(vm)
                .remove_property_without_transition(vm, metadata.offset);
            // The dictionary moved the last key to the vacated slot. Move its value with it.
            if metadata.offset != last {
                self.write_direct(metadata.offset, self.get_direct(last));
            }
        }
        self.write_direct(last, Value::UNDEFINED);
    }

    pub fn set_prototype(&self, vm: &Vm, new_prototype: Option<Gc<Object>>) {
        if self.prototype() == new_prototype {
            return;
        }
        self.shape
            .set(self.shape().create_prototype_transition(vm, new_prototype));
    }

    pub fn set_realm_and_prototype(&self, vm: &Vm, realm: Gc<Realm>, new_prototype: Option<Gc<Object>>) {
        if self.shape().realm() == realm {
            self.set_prototype(vm, new_prototype);
            return;
        }
        self.shape.set(
            self.shape()
                .create_prototype_transition_into_realm(vm, realm, new_prototype),
        );
    }

    // Non-standard methods

    pub fn for_each_own_property_with_enumerability(
        &self,
        vm: &Vm,
        mut callback: impl FnMut(&PropertyKey, bool) -> ThrowCompletionOr<()>,
    ) -> ThrowCompletionOr<()> {
        if self.eligible_for_own_property_enumeration_fast_path() {
            let mut keys = Vec::with_capacity(
                self.indexed_real_size()
                    + self.shape().property_count() as usize
                    + usize::from(self.has_magical_length_property()),
            );

            self.for_each_indexed_property(|index, property| {
                keys.push((NonSymbolPropertyKey::from(index), property.attributes.is_enumerable()));
            });

            if self.has_magical_length_property() {
                keys.push((NonSymbolPropertyKey::from(NAMES.length.as_string().clone()), false));
            }

            self.shape()
                .for_each_property_in_insertion_order(|property_key, metadata| {
                    if property_key.is_string() {
                        keys.push((
                            NonSymbolPropertyKey::from(property_key.as_string().clone()),
                            metadata.attributes.is_enumerable(),
                        ));
                    }
                    ControlFlow::Continue(())
                });

            for (property_key, enumerable) in &keys {
                callback(property_key, *enumerable)?;
            }
        } else {
            let keys = self.internal_own_property_keys(vm)?;
            for index in 0..keys.len() {
                let key = keys.get(index).expect("the index is in bounds");
                let property_key = PropertyKey::from_value(vm, key)?;
                if property_key.is_symbol() {
                    continue;
                }
                let descriptor =
                    self.internal_get_own_property_with_parts(vm, &property_key, WantedAccessorParts::Neither)?;
                let mut enumerable = false;
                if let Some(descriptor) = descriptor {
                    enumerable = descriptor
                        .enumerable
                        .expect("a property descriptor of an own property is complete");
                }
                callback(&property_key, enumerable)?;
            }
        }
        Ok(())
    }

    pub fn own_properties_count(&self) -> usize {
        self.indexed_real_size()
            + self.shape().property_count() as usize
            + usize::from(self.has_magical_length_property())
    }

    // Simple side-effect free property lookup, following the prototype chain. Non-standard.
    pub fn get_without_side_effects(&self, vm: &Vm, property_key: &PropertyKey) -> Value {
        let mut object = Some(self.as_gc());
        while let Some(current) = object {
            if current.is_ecmascript_function_object() {
                cast_ref::<Object, EcmascriptFunctionObject>(&current).reify_lazy_property(vm, property_key);
            }
            if let Some(value_and_attributes) = current.storage_get(vm, property_key) {
                return value_and_attributes.value;
            }
            object = current.prototype();
        }
        Value::UNDEFINED
    }

    #[allow(clippy::too_many_arguments)]
    pub fn define_native_function(
        &self,
        vm: &Vm,
        realm: Gc<Realm>,
        property_key: &PropertyKey,
        native_function: RawNativeFunctionPointer,
        length: i32,
        attribute: PropertyAttributes,
        builtin: Option<Builtin>,
    ) {
        let function = RawNativeFunction::create(vm, native_function, length, property_key, Some(realm), None, builtin);
        self.define_direct_property(vm, property_key, Value::from_object(function), attribute);
    }

    pub fn define_direct_property(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        value: Value,
        attributes: PropertyAttributes,
    ) {
        self.storage_set(vm, property_key, ValueAndAttributes::new(value, attributes));
    }

    pub fn get_engine_private_property(&self, key: Gc<Symbol>) -> Option<ValueAndAttributes> {
        assert!(key.is_private());
        self.storage_get_symbol(&PropertyKey::from(key))
    }

    pub fn set_engine_private_property(&self, vm: &Vm, key: Gc<Symbol>, value: Value) {
        assert!(key.is_private());
        self.storage_set(
            vm,
            &PropertyKey::from(key),
            ValueAndAttributes::new(value, PropertyAttributes::default()),
        );
    }

    pub fn delete_engine_private_property(&self, vm: &Vm, key: Gc<Symbol>) {
        assert!(key.is_private());
        let property_key = PropertyKey::from(key);
        if self.storage_has(&property_key) {
            self.storage_delete(vm, &property_key);
        }
    }

    pub fn define_native_accessor(
        &self,
        vm: &Vm,
        realm: Gc<Realm>,
        property_key: &PropertyKey,
        getter: RawNativeFunctionPointer,
        setter: RawNativeFunctionPointer,
        attribute: PropertyAttributes,
    ) {
        self.define_native_accessor_with_functions(
            vm,
            realm,
            property_key,
            NativeAccessorFunctions::Raw { getter, setter },
            attribute,
        );
    }

    /// Defines the prototype property of the constructor that this is, which nothing can change.
    pub fn define_constructor_prototype(&self, vm: &Vm, prototype: Gc<Object>) {
        self.define_direct_property(
            vm,
            &NAMES.prototype,
            Value::from_object(prototype),
            PropertyAttributes::new(0),
        );
    }

    /// Defines the length property of the function that this is.
    pub fn define_function_length(&self, vm: &Vm, length: i32) {
        self.define_direct_property(
            vm,
            &NAMES.length,
            Value::from_i32(length),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );
    }

    /// Defines the @@toStringTag property, which says what Object.prototype.toString() calls this object.
    pub fn define_to_string_tag(&self, vm: &Vm, tag: &str) {
        self.define_direct_property(
            vm,
            &PropertyKey::from(vm.well_known_symbols().to_string_tag),
            Value::from_string(PrimitiveString::create_from_fly_string(
                vm,
                &Utf16FlyString::from_utf8(tag),
            )),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );
    }

    /// The accessor in the named property at `offset`, which holds one. A shared accessor there (see NativeAccessor)
    /// is replaced by one of the property's own first, whose functions can be made and changed.
    pub fn own_accessor(&self, vm: &Vm, offset: u32) -> Gc<Accessor> {
        let accessor = self.get_direct(offset).as_accessor();
        if !accessor.is_shared() {
            return accessor;
        }
        let accessor = if accessor.is_static_placeholder() {
            let property_key = self.shape().key_at_offset(offset).expect("the shape has the property");
            let accessor = self.make_static_property(vm, &property_key, offset).as_accessor();
            if !accessor.is_shared() {
                return accessor;
            }
            accessor
        } else {
            accessor
        };
        let shared_accessor: &NativeAccessor = cast_ref(&*accessor);
        let own_accessor = shared_accessor.own_copy(vm, self.shape().realm()).upcast();
        self.replace_direct(vm, offset, Value::from_accessor(own_accessor));
        own_accessor
    }

    /// Defines an accessor property whose getter and setter are made from `functions` in `realm` when something first
    /// asks for them (see NativeAccessor).
    pub fn define_native_accessor_with_functions(
        &self,
        vm: &Vm,
        realm: Gc<Realm>,
        property_key: &PropertyKey,
        functions: NativeAccessorFunctions,
        attribute: PropertyAttributes,
    ) {
        // NB: A record keeps a string key alive by itself, and nothing keeps a symbol alive for it. An accessor that
        //     is there already keeps the part that this does not define.
        if property_key.is_string()
            && !self
                .storage_get(vm, property_key)
                .is_some_and(|property| property.value.is_accessor())
        {
            let record = vm.native_accessor_records().index_of(property_key, functions);
            // NB: A property that holds a shared accessor gets one of its own in the realm of its object.
            let accessor = if realm == self.shape().realm() {
                NativeAccessor::shared(vm, record, self.has_global_object_flag())
            } else {
                NativeAccessor::create(vm, realm, record, self.has_global_object_flag())
            };
            self.define_direct_property(vm, property_key, Value::from_accessor(accessor.upcast()), attribute);
            return;
        }
        let getter = functions.make_function(vm, realm, property_key, AccessorPart::Getter);
        let setter = functions.make_function(vm, realm, property_key, AccessorPart::Setter);
        self.define_direct_accessor(vm, property_key, getter, setter, attribute);
    }

    pub fn define_direct_accessor(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        getter: Option<Gc<FunctionObject>>,
        setter: Option<Gc<FunctionObject>>,
        attributes: PropertyAttributes,
    ) {
        if self.has_global_object_flag() {
            for function in [&getter, &setter].into_iter().flatten() {
                function.set_is_global_object_accessor();
            }
        }
        let existing_property = self.storage_get(vm, property_key).unwrap_or_default();
        if existing_property.value.is_accessor() {
            let accessor = match existing_property.property_offset {
                Some(property_offset) => self.own_accessor(vm, property_offset),
                None => existing_property.value.as_accessor(),
            };
            if getter.is_some() {
                accessor.set_getter(getter);
            }
            if setter.is_some() {
                accessor.set_setter(setter);
            }
            // NB: Changing the accessor in its slot changes the value of the property, as replacing it would.
            let shape = self.shape();
            if shape.has_watched_slots()
                && let Some(metadata) = shape.lookup(property_key)
            {
                shape.note_slot_replacement(vm, metadata.offset, Value::from_accessor(accessor));
            }
        } else {
            let accessor = Accessor::create(vm, getter, setter, None);
            self.define_direct_property(vm, property_key, Value::from_accessor(accessor), attributes);
        }
    }

    // Cache the getter's result in an engine-private property on this object.
    pub fn define_direct_cached_accessor(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        getter: Option<Gc<FunctionObject>>,
        setter: Option<Gc<FunctionObject>>,
        attributes: PropertyAttributes,
        cache_on_receiver: bool,
    ) {
        self.clear_cached_accessor_value(vm, property_key);
        self.define_direct_accessor(vm, property_key, getter, setter, attributes);

        let property = self
            .storage_get(vm, property_key)
            .expect("the accessor was just defined");
        assert!(property.value.is_accessor());
        let accessor = property.value.as_accessor();
        accessor.set_cache_on_receiver(cache_on_receiver);
        if cache_on_receiver || accessor.cached_value_key().is_none() {
            accessor.set_cached_value_key(Some(Symbol::create_private(vm)));
        }
    }

    pub fn clear_cached_accessor_value(&self, vm: &Vm, property_key: &PropertyKey) {
        let Some(property) = self.storage_get(vm, property_key) else {
            return;
        };
        if !property.value.is_accessor() {
            return;
        }
        let Some(cached_value_key) = property.value.as_accessor().cached_value_key() else {
            return;
        };
        self.delete_engine_private_property(vm, cached_value_key);
    }

    /// Records a property of a web platform interface that is not implemented, so that reading it can be reported
    /// without making it observable to JavaScript.
    pub fn define_unimplemented_property(&self, vm: &Vm, property_name: Utf16FlyString) {
        self.set_flag(object_flag::HAS_UNIMPLEMENTED_PROPERTIES);
        vm.unimplemented_properties()
            .borrow_mut()
            .entry(Gc::from_ref(self))
            .or_default()
            .insert(property_name);
    }

    fn is_unimplemented_property(&self, vm: &Vm, property_key: &PropertyKey) -> bool {
        if !self.has_unimplemented_properties() || !property_key.is_string() {
            return false;
        }
        vm.unimplemented_properties()
            .borrow()
            .get(&Gc::from_ref(self))
            .is_some_and(|properties| properties.contains(property_key.as_string()))
    }

    /// Steps 2 to 4 of ObjectDefineProperties for descriptor maps that
    /// require no user code. Indices precede strings, and symbols come last.
    /// On failure the caller can discard everything collected so far.
    fn collect_stored_descriptors(
        &self,
        fields: &DescriptorFieldCache,
        mut append: impl FnMut(PropertyKey, PropertyDescriptor),
    ) -> bool {
        // A stored descriptor must itself be an object. Accessors and
        // placeholders fail that check and take the ordinary path.
        if !self.enumerable_own_properties_are_in_storage()
            || self.methods().internal_get.is_some()
            || self.has_static_placeholders()
        {
            return false;
        }
        let mut collect = |key: PropertyKey, value: Value| {
            if !value.is_object() {
                return false;
            }
            let Some(descriptor) = fields.read_descriptor(&value.as_object()) else {
                return false;
            };
            append(key, descriptor);
            true
        };
        let mut valid = true;
        if self.indexed_storage_kind() != IndexedStorageKind::None {
            self.for_each_indexed_property(|index, entry| {
                if valid && entry.attributes.is_enumerable() {
                    valid = collect(PropertyKey::from(index), entry.value);
                }
            });
            if !valid {
                return false;
            }
        }
        let shape = self.shape();
        let mut has_symbols = false;
        for symbols in [false, true] {
            shape.for_each_property_in_insertion_order(|key, metadata| {
                if !metadata.attributes.is_enumerable() || key.is_private() {
                    return ControlFlow::Continue(());
                }
                has_symbols |= key.is_symbol();
                if key.is_symbol() != symbols {
                    return ControlFlow::Continue(());
                }
                if !collect(key.clone(), self.get_direct(metadata.offset)) {
                    valid = false;
                    return ControlFlow::Break(());
                }
                ControlFlow::Continue(())
            });
            if !valid || !has_symbols {
                break;
            }
        }
        valid
    }

    /// On an extensible, empty ordinary object all keys are new and
    /// defining them cannot fail or run user code.
    #[inline]
    pub(crate) fn can_add_all_properties(&self) -> bool {
        let shape = self.shape();
        shape.property_count() == 0
            && self.indexed_storage_kind() == IndexedStorageKind::None
            && self.extensible()
            && !shape.is_prototype_shape()
            && !shape.is_dictionary()
            && core::ptr::eq(self.class(), Self::CLASS)
            && !self.has_unimplemented_properties()
            && !self.has_static_placeholders()
            && !self.has_global_object_flag()
    }

    /// A map with default properties provides one definition per slot.
    /// No code can observe the order in which we read data descriptors,
    /// and the result shape preserves the map's key order, even after
    /// dictionary deletions or when strings and symbols are interleaved.
    fn try_add_named_properties(&self, vm: &Vm, defer_gc: &DeferGc<'_>, props: &Object) -> bool {
        let shape = props.shape();
        // SAFETY: Collection is deferred, and the conversion below does
        // not call user code or change any of the input slots.
        let input = unsafe { props.named_property_values() };
        if input.is_empty() {
            return true;
        }
        const INLINE_CAPACITY: usize = 16;
        let mut values = defer_gc.cover(SmallVec::<[Value; INLINE_CAPACITY]>::new());
        let mut attributes = SmallVec::<[PropertyAttributes; INLINE_CAPACITY]>::new();
        if input.len() > INLINE_CAPACITY {
            values.reserve_exact(input.len());
            attributes.reserve_exact(input.len());
        }
        let fields = vm.descriptor_field_cache();
        for &value in input {
            if !value.is_object() {
                return false;
            }
            let Some((value, attrs)) = fields.read_new_property(vm, &value.as_object()) else {
                return false;
            };
            values.push(value);
            attributes.push(attrs);
        }
        let result = shape.shape_after_definitions(vm, self.shape(), &attributes);
        self.ensure_named_storage_capacity(result.property_count());
        self.initialize_direct_values(&values);
        self.shape.set(result);
        true
    }

    fn definition_capacity(&self) -> usize {
        let shape = self.shape();
        if shape.has_default_string_properties_in_order() {
            shape.property_count() as usize
        } else {
            0
        }
    }

    /// The JIT can fall back to the builtin if the target is still
    /// unchanged and none of the descriptor reads have run user code.
    #[cfg(feature = "jit")]
    pub(crate) fn try_define_properties_in_storage(&self, vm: &Vm, properties: Value) -> bool {
        properties.is_object()
            && self.can_add_all_properties()
            && self.try_add_all_properties(vm, &properties.as_object())
    }

    fn try_add_all_properties(&self, vm: &Vm, props: &Object) -> bool {
        debug_assert!(self.can_add_all_properties());
        DeferGc::scope(vm, |defer_gc| {
            if props.own_property_keys_are_those_of_its_shape()
                && props.shape().has_only_default_properties()
                && props.methods().internal_get.is_none()
                && !props.has_static_placeholders()
            {
                return self.try_add_named_properties(vm, defer_gc, props);
            }
            let capacity = props.definition_capacity();
            let mut list = defer_gc.cover(SmallVec::<[(PropertyKey, PropertyDescriptor); 8]>::with_capacity(
                capacity,
            ));
            if !props.collect_stored_descriptors(vm.descriptor_field_cache(), |key, descriptor| {
                list.push((key, descriptor));
            }) {
                return false;
            }
            // All descriptors, even those that refer to the target, must
            // have been read before adding the first property.
            self.ensure_named_storage_capacity(capacity as u32);
            for (key, descriptor) in list.iter_mut() {
                add_property_from_descriptor(vm, self, key, descriptor);
            }
            true
        })
    }

    // 20.1.2.3.1 ObjectDefineProperties ( O, Properties ), https://tc39.es/ecma262/#sec-objectdefineproperties
    pub fn define_properties(&self, vm: &Vm, properties: Value) -> ThrowCompletionOr<Gc<Object>> {
        // 1. Let props be ? ToObject(Properties).
        let props = properties.to_object(vm)?;

        let shape = props.shape();
        if shape.property_count() == 0 && props.own_property_keys_are_those_of_its_shape() {
            return Ok(self.as_gc());
        }
        // 3. Let descriptors be a new empty List.
        let add_all = self.can_add_all_properties();
        let descriptors = MarkedVec::with_capacity(vm, if add_all { 0 } else { props.definition_capacity() });
        let collected = if add_all {
            self.try_add_all_properties(vm, &props)
        } else {
            // Keep collection deferred while appending to the list under the
            // source shape's borrow. Definitions below can run user code.
            DeferGc::scope(vm, |_| {
                props.collect_stored_descriptors(vm.descriptor_field_cache(), |key, descriptor| {
                    descriptors.push((key, descriptor));
                })
            })
        };
        if !collected {
            descriptors.clear();
            // 2. Let keys be ? props.[[OwnPropertyKeys]]().
            let keys = props.internal_own_property_keys(vm)?;

            // 4. For each element nextKey of keys, do
            for index in 0..keys.len() {
                let next_key = keys.get(index).expect("the index is in bounds");
                let property_key = PropertyKey::from_value(vm, next_key).must();

                // a. Let propDesc be ? props.[[GetOwnProperty]](nextKey).
                let property_descriptor = props.internal_get_own_property(vm, &property_key)?;

                // b. If propDesc is not undefined and propDesc.[[Enumerable]] is true, then
                if let Some(property_descriptor) = property_descriptor
                    && property_descriptor
                        .enumerable
                        .expect("a property descriptor of an own property is complete")
                {
                    // i. Let descObj be ? Get(props, nextKey).
                    let descriptor_object = props.get(vm, &property_key)?;

                    // ii. Let desc be ? ToPropertyDescriptor(descObj).
                    let descriptor = to_property_descriptor(vm, descriptor_object)?;

                    // iii. Append the pair (a two element List) consisting of nextKey and desc to the end of descriptors.
                    descriptors.push((property_key, descriptor));
                }
            }
        }

        // 5. For each element pair of descriptors, do
        for (name, descriptor) in descriptors.values().iter() {
            // a. Let P be the first element of pair.
            // b. Let desc be the second element of pair.
            let mut descriptor = *descriptor;
            // c. Perform ? DefinePropertyOrThrow(O, P, desc).
            self.define_property_or_throw(vm, name, &mut descriptor)?;
        }

        // 6. Return O.
        Ok(self.as_gc())
    }

    // 14.7.5.9 EnumerateObjectProperties ( O ), https://tc39.es/ecma262/#sec-enumerate-object-properties
    /// Calls `callback` with each key until it returns something, which this then returns. Throws propagate as errors.
    pub fn enumerate_object_properties<T>(
        &self,
        vm: &Vm,
        mut callback: impl FnMut(Value) -> Option<T>,
    ) -> ThrowCompletionOr<Option<T>> {
        // 1. Return an Iterator object (27.1.1.2) whose next method iterates over all the String-valued keys of enumerable properties of O. The iterator object is never directly accessible to ECMAScript code. The mechanics and order of enumerating the properties is not specified but must conform to the rules specified below.
        //    * Returned property keys do not include keys that are Symbols.
        //    * Properties of the target object may be deleted during enumeration.
        //    * A property that is deleted before it is processed is ignored.
        //    * If new properties are added to the target object during enumeration, the newly added properties are not guaranteed to be processed in the active enumeration.
        //    * A property name will be returned at most once in any enumeration.
        //    * Enumerating the properties of the target object includes enumerating properties of its prototype, and the prototype of the prototype, and so on, recursively.
        //    * A property of a prototype is not processed if it has the same name as a property that has already been processed.

        let mut visited: HashSet<Utf16FlyString> = HashSet::new();

        let mut target = Some(self.as_gc());
        while let Some(current_target) = target {
            let own_keys = current_target.internal_own_property_keys(vm)?;
            for index in 0..own_keys.len() {
                let key = own_keys.get(index).expect("the index is in bounds");
                if !key.is_string() {
                    continue;
                }
                let property_key = to_utf16_fly_string(&key.as_string().utf16_string());
                if visited.contains(&property_key) {
                    continue;
                }
                let descriptor =
                    current_target.internal_get_own_property(vm, &PropertyKey::from(property_key.clone()))?;
                let Some(descriptor) = descriptor else {
                    continue;
                };
                visited.insert(property_key);
                if !descriptor
                    .enumerable
                    .expect("a property descriptor of an own property is complete")
                {
                    continue;
                }
                if let Some(completion) = callback(key) {
                    return Ok(Some(completion));
                }
            }

            target = current_target.internal_get_prototype_of(vm)?;
        }

        Ok(None)
    }

    // 7.1.1.1 OrdinaryToPrimitive ( O, hint ), https://tc39.es/ecma262/#sec-ordinarytoprimitive
    pub fn ordinary_to_primitive(&self, vm: &Vm, preferred_type: PreferredType) -> ThrowCompletionOr<Value> {
        assert!(preferred_type == PreferredType::String || preferred_type == PreferredType::Number);

        let method_names = if preferred_type == PreferredType::String {
            // 1. If hint is string, then
            // a. Let methodNames be « "toString", "valueOf" ».
            [SpecialPropertyKey::ToString, SpecialPropertyKey::ValueOf]
        } else {
            // 2. Else,
            // a. Let methodNames be « "valueOf", "toString" ».
            [SpecialPropertyKey::ValueOf, SpecialPropertyKey::ToString]
        };

        // 3. For each element name of methodNames, do
        for method_name in method_names {
            // a. Let method be ? Get(O, name).
            let method = special_property_cache::get(vm, self, method_name)?;

            // b. If IsCallable(method) is true, then
            if method.is_function() {
                // OPTIMIZATION: %Object.prototype.valueOf% gives the object, and %Object.prototype.toString% gives
                //               what the special property cache knows, if it does, without running code.
                if ObjectPrototype::is_value_of_function(vm, method.as_function()) {
                    continue;
                }
                if ObjectPrototype::is_to_string_function(vm, method.as_function()) {
                    let result = special_property_cache::object_to_string(vm, self);
                    if !result.is_empty() {
                        return Ok(result);
                    }
                }

                // i. Let result be ? Call(method, O).
                let result = call(vm, method, Value::from_object(self.as_gc()), &[])?;

                // ii. If Type(result) is not Object, return result.
                if !result.is_object() {
                    return Ok(result);
                }
            }
        }

        // 4. Throw a TypeError exception.
        vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::Convert,
            &[
                &"object",
                &if preferred_type == PreferredType::String {
                    "string"
                } else {
                    "number"
                },
            ],
        )
    }

    // Flags

    pub fn extensible(&self) -> bool {
        self.has_flag(object_flag::IS_EXTENSIBLE)
    }

    /// Avoid the native frame where preventing extensions has the ordinary behavior and
    /// does not reify lazy function properties or invalidate a prototype chain.
    #[cfg(feature = "jit")]
    pub(crate) fn try_prevent_extensions(&self, vm: &Vm) -> bool {
        if self.methods().internal_prevent_extensions.is_some()
            || self.is_ecmascript_function_object()
            || self.shape().is_prototype_shape()
        {
            return false;
        }
        self.set_non_extensible(vm);
        true
    }

    pub fn set_non_extensible(&self, vm: &Vm) {
        self.clear_flag(object_flag::IS_EXTENSIBLE);
        if self.shape().is_non_extensible() {
            return;
        }
        // NB: Reifying lazy function properties rebuilds the shape without the flag, so it comes first.
        self.reify_lazy_function_properties(vm);
        let shape = self.shape();
        if shape.is_dictionary() {
            self.dictionary_shape_to_change_in_place(vm)
                .set_non_extensible_without_transition(vm);
        } else {
            self.shape.set(shape.create_non_extensible_transition(vm));
        }
    }

    fn has_flag(&self, flag: u16) -> bool {
        self.flags.get() & flag != 0
    }

    fn set_flag(&self, flag: u16) {
        self.flags.set(self.flags.get() | flag);
    }

    fn clear_flag(&self, flag: u16) {
        self.flags.set(self.flags.get() & !flag);
    }

    // NOTE: Any subclass of Object that overrides property access slots ([[Get]], [[Set]] etc)
    //       to customize access to indexed properties (properties where the name is a positive integer)
    //       must return true for this, to opt out of optimizations that rely on assumptions that
    //       might not hold when property access behaves differently.
    pub fn may_interfere_with_indexed_property_access(&self) -> bool {
        self.has_flag(object_flag::MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS)
    }

    pub fn set_may_interfere_with_indexed_property_access(&self) {
        self.set_flag(object_flag::MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS);
    }

    // Objects with this flag must not participate in AddOwnProperty IC caching:
    // ordinary_set_with_own_descriptor() skips emitting AddOwnProperty metadata,
    // and AddOwnProperty cache-hit paths check the flag before consuming an
    // existing cache entry. Both sides are required: a plain object can share a
    // Shape* with a flagged object, e.g. Object.create(Element.prototype), and
    // prime a cache entry; the flagged object must still fail the consumption
    // check. Conversely, only checking consumption would leave permanently-dead
    // cache entries that evict useful ones.
    pub fn requires_slow_add_own_property(&self) -> bool {
        self.has_flag(object_flag::REQUIRES_SLOW_ADD_OWN_PROPERTY)
    }

    pub fn clear_requires_slow_add_own_property(&self) {
        self.clear_flag(object_flag::REQUIRES_SLOW_ADD_OWN_PROPERTY);
    }

    pub fn is_platform_object(&self) -> bool {
        self.has_flag(object_flag::IS_PLATFORM_OBJECT)
    }

    pub fn is_function(&self) -> bool {
        self.has_flag(object_flag::IS_FUNCTION)
    }

    pub fn set_is_function(&self) {
        self.set_flag(object_flag::IS_FUNCTION);
    }

    pub fn clear_is_function(&self) {
        self.clear_flag(object_flag::IS_FUNCTION);
    }

    pub fn set_is_raw_native_function(&self) {
        self.set_flag(object_flag::IS_RAW_NATIVE_FUNCTION);
    }

    pub fn set_is_direct_getter_function(&self) {
        self.set_flag(object_flag::IS_DIRECT_GETTER_FUNCTION);
    }

    pub fn has_global_object_flag(&self) -> bool {
        self.has_flag(object_flag::IS_GLOBAL_OBJECT)
    }

    pub fn set_global_object_flag(&self) {
        self.set_flag(object_flag::IS_GLOBAL_OBJECT);
    }

    pub fn is_global_object_accessor(&self) -> bool {
        self.has_flag(object_flag::IS_GLOBAL_OBJECT_ACCESSOR)
    }

    pub fn set_is_global_object_accessor(&self) {
        self.set_flag(object_flag::IS_GLOBAL_OBJECT_ACCESSOR);
    }

    pub fn is_ecmascript_function_object(&self) -> bool {
        self.has_flag(object_flag::IS_ECMASCRIPT_FUNCTION_OBJECT)
    }

    pub fn set_is_ecmascript_function_object(&self) {
        self.set_flag(object_flag::IS_ECMASCRIPT_FUNCTION_OBJECT);
    }

    // B.3.7 The [[IsHTMLDDA]] Internal Slot, https://tc39.es/ecma262/#sec-IsHTMLDDA-internal-slot
    pub fn is_htmldda(&self) -> bool {
        self.has_flag(object_flag::IS_HTMLDDA)
    }

    pub fn set_is_htmldda(&self, vm: &Vm) {
        self.set_flag(object_flag::IS_HTMLDDA);
        crate::jit::dependencies::note_htmldda_object(vm);
    }

    pub fn has_magical_length_property(&self) -> bool {
        self.has_flag(object_flag::HAS_MAGICAL_LENGTH_PROPERTY)
    }

    pub fn set_has_magical_length_property(&self) {
        self.set_flag(object_flag::HAS_MAGICAL_LENGTH_PROPERTY);
    }

    pub fn is_typed_array(&self) -> bool {
        self.has_flag(object_flag::IS_TYPED_ARRAY)
    }

    pub fn set_is_typed_array(&self) {
        self.set_flag(object_flag::IS_TYPED_ARRAY);
    }

    pub fn has_static_placeholders(&self) -> bool {
        self.has_flag(object_flag::HAS_STATIC_PLACEHOLDERS)
    }

    /// Whether the first lookup of the property with the key may have yet to make its value. False for an object without
    /// the property, and for an array index, which is no property of the shape.
    #[cfg(feature = "jit")]
    pub(crate) fn property_may_wait_for_value(&self, property_key: &PropertyKey) -> bool {
        self.has_static_placeholders()
            && !property_key.is_number()
            && self
                .shape()
                .lookup(property_key)
                .is_some_and(|metadata| is_static_placeholder(self.get_direct(metadata.offset)))
    }

    pub fn set_has_static_placeholders(&self) {
        self.set_flag(object_flag::HAS_STATIC_PLACEHOLDERS);
    }

    pub(crate) fn has_unimplemented_properties(&self) -> bool {
        self.has_flag(object_flag::HAS_UNIMPLEMENTED_PROPERTIES)
    }

    pub fn has_parameter_map(&self) -> bool {
        self.shape().has_parameter_map()
    }

    pub fn shape(&self) -> Gc<Shape> {
        self.shape.get()
    }

    pub fn prototype(&self) -> Option<Gc<Object>> {
        self.shape().prototype()
    }

    pub fn convert_to_prototype_if_needed(&self, vm: &Vm) {
        if self.shape().is_prototype_shape() {
            return;
        }
        // NB: Functions with lazy properties have shapes of their own, which no prototype shape is.
        self.reify_lazy_function_properties(vm);
        self.shape.set(self.shape().clone_for_prototype(vm));
    }

    // Check offsets from both shape lookups and inline caches before
    // handing out a pointer into the object's named property storage.
    fn named_property_slot(&self, index: u32) -> *mut Value {
        assert!(index < self.named_storage_capacity());
        self.named_properties.get().wrapping_add(index as usize)
    }

    pub fn get_direct(&self, index: u32) -> Value {
        // SAFETY: The index is within the named storage.
        unsafe { self.named_property_slot(index).read() }
    }

    // NB: Every write to a named-property slot goes through one of the methods below, each of which says why
    //     the write needs no more than it does, so that what depends on a slot keeping its value is told of each write
    //     that changes it.
    fn write_direct(&self, index: u32, value: Value) {
        // SAFETY: The index is within the named storage.
        unsafe { value_storage::store(self.named_property_slot(index), value) };
    }

    /// The caller must initialize the slot before anything can observe the object or move its storage.
    pub(crate) fn named_slot_to_initialize(&self, index: u32) -> *mut Value {
        debug_assert!(!self.shape().is_slot_watched(index));
        self.named_property_slot(index)
    }

    /// Gives a slot its first value, which nothing can have read yet: a slot of an object that is being created, a
    /// slot of a property that was just added, or the slot of a static property whose value the first lookup makes.
    pub fn initialize_direct(&self, index: u32, value: Value) {
        // SAFETY: The index is within the named storage.
        unsafe { value_storage::store(self.named_slot_to_initialize(index), value) };
    }

    /// Initializes a newly created object's named properties in slot order.
    #[inline]
    pub(super) fn initialize_direct_values(&self, values: &[Value]) {
        if let [value] = values {
            self.initialize_direct(0, *value);
            return;
        }
        assert!(values.len() <= self.named_storage_capacity() as usize);
        debug_assert!((0..values.len() as u32).all(|offset| !self.shape().is_slot_watched(offset)));
        // SAFETY: The named storage has room for the values, and the caller has the values in a separate slice.
        unsafe {
            core::ptr::copy_nonoverlapping(values.as_ptr(), self.named_properties.get(), values.len());
            value_storage::remember_range(self.named_properties.get(), values.len());
        }
    }

    /// Give an object with no named properties a copy of all the named slots of `from`.
    #[inline(always)]
    fn clone_named_properties(&self, shape: Gc<Shape>, from: &Object) {
        debug_assert_eq!(self.shape().property_count(), 0);
        let count = shape.property_count();
        debug_assert_eq!(count, from.shape().property_count());
        let capacity = self.named_storage_capacity();
        if count <= capacity {
            self.copy_direct_from(from, count);
        } else {
            self.move_named_storage_out_of_line(capacity, count, Some(from));
        }
        self.shape.set(shape);
    }

    /// Copy the first `count` slots into freshly initialized storage, or overwrite slots whose
    /// replacement cannot be observed by a watchpoint or a dependency on the global object.
    #[inline]
    fn copy_direct_from(&self, from: &Object, count: u32) {
        debug_assert!(!self.shape().has_watched_slots() && !self.has_global_object_flag());
        assert!(!core::ptr::eq(self, from));
        assert!(count <= self.named_storage_capacity() && count <= from.named_storage_capacity());
        // SAFETY: The named storage of each object holds at least `count` values, and the two are not the same storage,
        // since the objects differ.
        unsafe {
            core::ptr::copy_nonoverlapping(from.named_properties.get(), self.named_properties.get(), count as usize);
            value_storage::remember_range(self.named_properties.get(), count as usize);
        }
    }

    /// Gives slots of this object the values that `from` has in the slots `moves` pairs them with, both slots of named
    /// properties of the two objects. Nothing depends on a slot of this object keeping its value: it is not the global
    /// object, and does not have a prototype shape.
    fn move_direct_from(&self, from: &Object, moves: &[CopyMove]) {
        let count = self.shape().property_count();
        debug_assert!(!self.shape().has_watched_slots() && !self.has_global_object_flag());
        let (capacity, from_capacity) = (self.named_storage_capacity(), from.named_storage_capacity());
        assert!(count <= capacity);
        let (values, from_values) = (self.named_properties.get(), from.named_properties.get());
        // SAFETY: Both slots of each move are within the named storage of their object. A move only copies a value, so
        // the storage may even be the same one.
        unsafe {
            for copy_move in moves {
                assert!(copy_move.to < capacity && copy_move.from < from_capacity);
                values
                    .add(copy_move.to as usize)
                    .write(from_values.add(copy_move.from as usize).read());
            }
            value_storage::remember_range(values, count as usize);
        }
    }

    /// Writes a value to the slot of an own writable data property where a property lookup cache recorded a write.
    /// Caches only record writes that need nothing but the write itself (see `replace_direct()`), and nothing relies on
    /// the value of a slot that caches write to (see `Shape::note_slot_written_by_caches()`).
    pub fn put_direct_from_cache(&self, index: u32, value: Value) {
        debug_assert!(!self.shape().is_slot_watched(index));
        self.write_direct(index, value);
    }

    /// Changes the value of the own named property in slot `index`, and tells what depends on the slot keeping its
    /// value.
    pub fn replace_direct(&self, vm: &Vm, index: u32, value: Value) {
        let shape = self.shape();
        if shape.has_watched_slots() && self.get_direct(index) != value {
            shape.note_slot_replacement(vm, index, self.get_direct(index));
        }
        // NB: JIT code may take the values of global object properties that were never assigned as constants.
        if self.has_global_object_flag() {
            let previous = self.get_direct(index);
            if !previous.is_undefined() && previous != value {
                crate::jit::dependencies::note_global_object_slot_assignments(vm, self, index..index + 1);
            }
        }
        self.write_direct(index, value);
    }

    pub(crate) fn inline_named_storage_pointer(&self) -> *mut Value {
        // Cell<Value> is a transparent UnsafeCell, so the inline storage may be written through this pointer.
        core::ptr::from_ref(&self.inline_named_storage)
            .cast::<Value>()
            .cast_mut()
    }

    /// Gives a new object without named properties the ones of `shape`, which other objects may have too.
    pub fn initialize_named_properties(&self, shape: Gc<Shape>, values: &[Value]) {
        assert!(self.shape().property_count() == 0 && !self.shape().is_prototype_shape());
        // NB: Dictionary shapes and prototype shapes belong to one object each.
        assert!(!shape.is_dictionary() && !shape.is_prototype_shape());
        self.insert_named_properties(shape, 0, values);
    }

    /// Puts the property values in front of the existing one in slot `index`, as `shape` has them.
    pub(crate) fn insert_named_properties(&self, shape: Gc<Shape>, index: u32, values: &[Value]) {
        let existing_count = self.shape().property_count();
        assert!(index <= existing_count);
        assert_eq!(shape.property_count() as usize, existing_count as usize + values.len());
        self.ensure_named_storage_capacity(shape.property_count());
        // SAFETY: The named storage has room for the existing and the new values, and `index` is at most the number of
        //         existing values.
        unsafe {
            let insertion_point = self.named_properties.get().add(index as usize);
            core::ptr::copy(
                insertion_point,
                insertion_point.add(values.len()),
                (existing_count - index) as usize,
            );
            core::ptr::copy_nonoverlapping(values.as_ptr(), insertion_point, values.len());
            value_storage::remember_range(insertion_point, values.len() + (existing_count - index) as usize);
        }
        self.shape.set(shape);
    }

    #[inline(always)]
    fn reify_lazy_function_properties(&self, vm: &Vm) {
        if self.is_ecmascript_function_object() {
            cast_ref::<Object, EcmascriptFunctionObject>(self).reify_lazy_properties(vm);
        }
    }

    /// NB: Inline storage starts at one of two offsets, within the object. Other storage is outside of it.
    #[inline(always)]
    pub(crate) fn named_storage_is_inline(&self) -> bool {
        self.named_properties
            .get()
            .addr()
            .wrapping_sub(core::ptr::from_ref(self).addr())
            <= core::mem::offset_of!(Object, inline_named_storage)
    }

    /// Whether the inline named storage of this plain object starts at the indexed elements word.
    fn named_storage_overlaps_indexed_elements(&self) -> bool {
        core::ptr::eq(self.named_properties.get(), self.indexed_elements.as_ptr().cast())
    }

    // Capacity of the current named-property storage in Values. Heap storage keeps its capacity in a
    // u32 just before the first element (see value_storage); inline storage is fixed.
    fn named_storage_capacity(&self) -> u32 {
        if self.named_storage_is_inline() {
            return self.inline_named_capacity.get().into();
        }
        // SAFETY: Out-of-line named storage is storage value_storage::allocate() returned.
        unsafe { value_storage::capacity(self.named_properties.get()) }
    }

    /// The VM whose heap the object lives in, for operations that allocate storage without being handed the VM.
    fn vm(&self) -> &Vm {
        Vm::of_cell(self)
    }

    #[inline(always)]
    pub(crate) fn ensure_named_storage_capacity(&self, needed: u32) {
        let old_capacity = self.named_storage_capacity();
        if needed <= old_capacity {
            return;
        }
        // Start with four values. Objects without inline slots would
        // otherwise allocate three times for their first three properties.
        let new_capacity = needed.max(old_capacity.saturating_mul(2).clamp(4, value_storage::MAX_CAPACITY));
        self.move_named_storage_out_of_line(old_capacity, new_capacity, None);
    }

    /// NB: The capacity of the storage never shrinks, which JIT code that added properties to an object it allocated
    ///     relies on.
    #[inline(never)]
    fn move_named_storage_out_of_line(&self, old_capacity: u32, new_capacity: u32, clone_from: Option<&Object>) {
        let overlapped_indexed_elements = self.named_storage_overlaps_indexed_elements();

        // NB: Callers may have given the object a shape with more properties than its storage has room for already, so
        //     nothing may visit it before the new storage is in place, and cached property additions read their cache
        //     entry after this. Storage allocation never collects garbage.
        let heap = self.vm().heap();
        let old_storage = self.named_properties.get();
        let large = old_capacity > value_storage::MAX_CELL_CAPACITY;
        let values = if let Some(from) = clone_from {
            // SAFETY: Allocation cannot collect and the new storage does not alias the source.
            unsafe { from.named_property_values() }
        } else {
            if large {
                // SAFETY: Named storage above this size is a separate large cell owned exclusively by the object.
                //         No borrower of its slots can grow the storage.
                if unsafe { value_storage::try_resize(heap, old_storage, new_capacity, Value::UNDEFINED) } {
                    return;
                }
            }
            // SAFETY: The object owns the old storage and storage allocation cannot collect.
            unsafe { ak::slice_from_raw_parts(old_storage, old_capacity as usize) }
        };
        let new_storage = value_storage::allocate_with_values(heap, new_capacity, values, Value::UNDEFINED);
        value_storage::install(&self.named_properties, new_storage);
        if large {
            // SAFETY: The object was the only owner of the previous large storage and has replaced it.
            unsafe { value_storage::release(heap, old_storage) };
        }
        if overlapped_indexed_elements {
            self.indexed_elements.set(core::ptr::null_mut());
        }
    }

    /// Frees up the indexed elements word, ahead of anything that reads or writes it.
    #[inline(always)]
    fn make_room_for_indexed_storage(&self) {
        if self.named_storage_overlaps_indexed_elements() {
            self.move_overlapping_named_storage_out_of_line();
        }
    }

    #[cold]
    fn move_overlapping_named_storage_out_of_line(&self) {
        let capacity = self.named_storage_capacity();
        self.move_named_storage_out_of_line(capacity, capacity, None);
    }

    // Indexed property storage

    pub fn indexed_storage_kind(&self) -> IndexedStorageKind {
        self.indexed_storage_kind.get()
    }

    pub fn indexed_array_like_size(&self) -> u32 {
        self.indexed_array_like_size.get()
    }

    /// Sets the number of indexed properties the object looks like it has. Every write of the number in the runtime
    /// goes through here. JIT code writes it too, but only in the objects it allocates and the arrays it appends to or
    /// pops from.
    #[inline(always)]
    fn set_indexed_array_like_size_field(&self, size: u32) {
        let had_none = self.indexed_array_like_size.get() == 0;
        self.indexed_array_like_size.set(size);
        // NB: Realms rely on their %Array.prototype% and %Object.prototype%, which have prototype shapes while they do,
        //     having no indexed properties until this tells them (see `runtime::realm_watchpoints`). Code the
        //     JIT compiles appends elements only to arrays that inherit from %Array.prototype%, which are neither, and
        //     its pops never make the number non-zero.
        if had_none && size != 0 && self.shape().is_prototype_shape() {
            realm_watchpoints::note_first_indexed_property_of_prototype(self.vm(), self);
        }
    }

    #[inline]
    pub(super) fn indexed_dictionary(&self) -> Gc<IndexedDictionary> {
        assert!(self.indexed_storage_kind() == IndexedStorageKind::Dictionary);
        if self.is_ecmascript_function_object() {
            return self.function_indexed_dictionary();
        }
        let dictionary = self.indexed_elements.get().cast::<IndexedDictionary>();
        // SAFETY: In dictionary mode the pointer is the object's dictionary cell, which the object traces.
        unsafe {
            Gc::from_non_null(
                core::ptr::NonNull::new(dictionary).expect("an object in dictionary mode has a dictionary"),
            )
        }
    }

    fn function_indexed_dictionary(&self) -> Gc<IndexedDictionary> {
        // NB: Marker threads read the dictionaries of functions while they trace them, all at once, so this reads
        //     the map without touching its borrow count.
        // SAFETY: Only the thread that owns the heap changes the map, and never while the map is read here: not
        //         while its collections mark, nor while the map is borrowed mutably, which this checks.
        let dictionaries = unsafe { self.vm().function_indexed_dictionaries.try_borrow_unguarded() }
            .expect("the indexed dictionaries of functions are not being changed");
        *dictionaries
            .get(&Gc::from_ref(self))
            .expect("a function in dictionary mode has a dictionary")
    }

    fn set_indexed_dictionary(&self, dictionary: Gc<IndexedDictionary>) {
        // SAFETY: This object owns its dictionary, including when the pointer is in the VM's side table.
        unsafe { libgc_api::member::remember(self) };
        if self.is_ecmascript_function_object() {
            self.vm()
                .function_indexed_dictionaries
                .borrow_mut()
                .insert(Gc::from_ref(self), dictionary);
        } else {
            self.make_room_for_indexed_storage();
            self.indexed_elements.set(dictionary.as_ptr().cast());
        }
    }

    // The number of packed elements that are really in the buffer. The logical size sits on the
    // Object while the capacity sits with the allocation, so the two can drift apart if the size
    // field is corrupted. Packed indexing goes through this, which keeps such a drift a wrong
    // answer rather than an access past the allocation.
    pub fn indexed_packed_element_count(&self) -> u32 {
        self.indexed_array_like_size().min(self.indexed_elements_capacity())
    }

    fn indexed_elements_capacity(&self) -> u32 {
        if !self.indexed_storage_kind().has_dense_storage() {
            return 0;
        }
        let elements = self.indexed_elements.get();
        if elements.is_null() {
            return 0;
        }
        // SAFETY: Packed and holey indexed storage is storage value_storage::allocate() returned.
        unsafe { value_storage::capacity(elements) }
    }

    #[inline(always)]
    fn indexed_element(&self, index: u32) -> Value {
        assert!(index < self.indexed_elements_capacity());
        // SAFETY: The index is within the elements buffer.
        unsafe { self.indexed_elements.get().add(index as usize).read() }
    }

    fn set_indexed_element(&self, index: u32, value: Value) {
        debug_assert_ne!(self.indexed_storage_kind(), IndexedStorageKind::Shared);
        assert!(index < self.indexed_elements_capacity());
        // SAFETY: The index is within the elements buffer.
        unsafe { value_storage::store(self.indexed_elements.get().add(index as usize), value) };
    }

    fn visit_indexed_elements(&self, count: u32, visitor: &mut Visitor) {
        if count == 0 {
            return;
        }
        // SAFETY: The count is within the elements buffer, and nothing writes it during a collection.
        let values = unsafe { ak::slice_from_raw_parts(self.indexed_elements.get(), count as usize) };
        visitor.visit_values(values);
    }

    /// Storage for at least `capacity` elements, all empty.
    fn allocate_indexed_elements(&self, capacity: u32) -> *mut Value {
        value_storage::allocate(self.vm().heap(), capacity, Value::EMPTY)
    }

    fn adopt_indexed_elements(&self, elements: *mut Value) {
        assert!(!self.is_ecmascript_function_object());
        self.make_room_for_indexed_storage();
        debug_assert!(self.indexed_elements.get().is_null());
        value_storage::install(&self.indexed_elements, elements);
    }

    fn free_indexed_elements(&self) {
        assert!(!self.is_ecmascript_function_object());
        if self.indexed_storage_kind() == IndexedStorageKind::None {
            return;
        }
        if self.indexed_storage_kind() == IndexedStorageKind::Dictionary {
            self.free_indexed_elements_dictionary();
        } else {
            self.drop_indexed_storage();
        }
        self.indexed_storage_kind.set(IndexedStorageKind::None);
        self.set_indexed_array_like_size_field(0);
    }

    fn drop_indexed_storage(&self) {
        let elements = self.indexed_elements.replace(core::ptr::null_mut());
        if self.indexed_storage_kind() == IndexedStorageKind::Shared {
            return;
        }
        // SAFETY: Only the object keeps the buffer, and it cannot be replaced while borrowed.
        unsafe { value_storage::release(self.vm().heap(), elements) };
    }

    /// Makes room for `capacity` elements in packed or holey indexed storage up front, so that filling them in does not
    /// grow the storage.
    pub(crate) fn reserve_indexed_elements(&self, capacity: u32) {
        if matches!(
            self.indexed_storage_kind(),
            IndexedStorageKind::Packed | IndexedStorageKind::Holey
        ) {
            self.ensure_indexed_elements(capacity);
        }
    }

    /// Turn immutable packed storage into a private, writable buffer. An append
    /// that would have to grow the private copy can make room in the same step.
    #[inline(never)]
    fn copy_shared_elements(&self, needed_capacity: u32) {
        debug_assert_eq!(self.indexed_storage_kind(), IndexedStorageKind::Shared);
        // SAFETY: Shared elements point into a value storage cell of the shape or an array.
        #[cfg(feature = "jit")]
        unsafe { value_storage::cell(self.indexed_elements.get()) }.note_copy();
        // SAFETY: The old values are immutable and allocating the copy does not collect.
        let values = unsafe { self.dense_indexed_values() };
        let capacity = needed_capacity.max(self.indexed_array_like_size());
        let elements = value_storage::allocate_with_values(self.vm().heap(), capacity, values, Value::EMPTY);
        value_storage::install(&self.indexed_elements, elements);
        self.indexed_storage_kind.set(IndexedStorageKind::Packed);
    }

    fn ensure_indexed_elements(&self, needed_capacity: u32) {
        assert!(!self.is_ecmascript_function_object());
        self.make_room_for_indexed_storage();
        if self.indexed_storage_kind() == IndexedStorageKind::Shared {
            self.copy_shared_elements(needed_capacity);
            return;
        }
        if !self.indexed_elements.get().is_null() && self.indexed_elements_capacity() >= needed_capacity {
            return;
        }
        self.resize_indexed_elements(needed_capacity);
    }

    fn resize_indexed_elements(&self, needed_capacity: u32) {
        debug_assert_ne!(self.indexed_storage_kind(), IndexedStorageKind::Shared);
        let heap = self.vm().heap();
        let old_capacity = self.indexed_elements_capacity();
        let old_elements = self.indexed_elements.get();
        // Grow by at least 50% when moving the storage, to limit the cost of copying its values. Double small storage,
        // as an array that grows one element at a time would otherwise move for almost every element at first.
        const MAX_CAPACITY_TO_DOUBLE: u32 = 16;
        let new_capacity = if needed_capacity >= old_capacity {
            let growth = if old_capacity <= MAX_CAPACITY_TO_DOUBLE {
                old_capacity
            } else {
                old_capacity.div_ceil(2)
            };
            let roomy_capacity = old_capacity.saturating_add(growth).min(value_storage::MAX_CAPACITY);
            needed_capacity.max(roomy_capacity).max(2)
        } else {
            needed_capacity
        };
        if old_capacity > value_storage::MAX_CELL_CAPACITY && new_capacity > value_storage::MAX_CELL_CAPACITY {
            // Growing in place doesn't copy the old elements, so cap the extra space for packed elements at 256 KiB.
            // Holey elements can require a scan to count the holes on each growth. Keep growing them by half.
            const MAX_IN_PLACE_GROWTH: u32 = 256 * 1024 / size_of::<Value>() as u32;
            let in_place_capacity = if self.indexed_storage_kind() == IndexedStorageKind::Packed {
                new_capacity.min(needed_capacity.max(old_capacity.saturating_add(MAX_IN_PLACE_GROWTH)))
            } else {
                new_capacity
            };
            // SAFETY: Only this object holds the storage, and a borrower cannot resize it.
            if unsafe { value_storage::try_resize(heap, old_elements, in_place_capacity, Value::EMPTY) } {
                return;
            }
        }

        let initial = if old_capacity == 0 {
            &[][..]
        } else {
            // SAFETY: The old storage has old_capacity initialized slots. Allocating
            // the new storage does not collect or change any of them.
            unsafe { ak::slice_from_raw_parts(old_elements, old_capacity.min(new_capacity) as usize) }
        };
        let new_elements = value_storage::allocate_with_values(heap, new_capacity, initial, Value::EMPTY);
        value_storage::install(&self.indexed_elements, new_elements);
        // SAFETY: The object was the only owner of the previous elements. Borrowers cannot grow the storage.
        unsafe { value_storage::release(heap, old_elements) };
    }

    fn transition_to_dictionary(&self, index: u32) {
        debug_assert!(self.indexed_storage_kind() != IndexedStorageKind::Dictionary);
        DeferGc::scope(self.vm(), |_| {
            let size = self.indexed_real_size() + usize::from(!self.indexed_has(index));
            let dictionary = IndexedDictionary::create(self.vm(), size);

            if self.indexed_storage_kind() != IndexedStorageKind::None {
                self.for_each_indexed_property(|index, element| {
                    dictionary.insert_new(index, element.value, element.attributes);
                });
                self.drop_indexed_storage();
            }

            self.set_indexed_dictionary(dictionary);
            self.indexed_storage_kind.set(IndexedStorageKind::Dictionary);
        });
    }

    #[cold]
    fn transition_to_dense(&self, kind: IndexedStorageKind) {
        assert!(matches!(kind, IndexedStorageKind::Packed | IndexedStorageKind::Holey));
        let elements = self.allocate_indexed_elements(self.indexed_array_like_size());
        self.indexed_dictionary().for_each(|index, element| {
            // SAFETY: Every index of the dictionary is below its array-like size, the size of the new buffer.
            unsafe { elements.add(index as usize).write(element.value) };
        });

        self.free_indexed_elements_dictionary();
        self.adopt_indexed_elements(elements);
        self.indexed_storage_kind.set(kind);
    }

    /// Forgets the object's dictionary, which is collected once nothing else holds it.
    fn free_indexed_elements_dictionary(&self) {
        if self.is_ecmascript_function_object() {
            self.vm()
                .function_indexed_dictionaries
                .borrow_mut()
                .remove(&Gc::from_ref(self));
            return;
        }
        self.indexed_elements.set(core::ptr::null_mut());
    }

    /// Whether this is an ordinary object or array where an absent index cannot be inherited.
    fn has_no_inherited_indices(&self) -> bool {
        if self.may_interfere_with_indexed_property_access() {
            return false;
        }
        if self.is_array_exotic_object() {
            return !self.is_array_proxy_target() && self.default_array_prototype_chain_intact();
        }
        if !core::ptr::eq(self.methods(), &raw const ORDINARY_OBJECT_METHODS) {
            return false;
        }
        let Some(prototype) = self.shape().prototype() else {
            return true;
        };
        let realm = self.shape().realm();
        // NB: The same watchpoint covers %Object.prototype% and the end of its chain.
        prototype == realm.object_prototype()
            && realm_watchpoints::default_array_prototype_chain_has_no_indexed_properties(realm)
    }

    /// The two Gets in AddEntriesFromIterable, when both are own data properties.
    #[inline]
    pub(crate) fn packed_entry(&self) -> Option<(Value, Value)> {
        if self.may_interfere_with_indexed_property_access() || !self.indexed_storage_kind().is_packed() {
            return None;
        }
        // SAFETY: No allocation or mutation can occur between reading the
        // storage and copying out both values.
        let &[key, value, ..] = (unsafe { self.dense_indexed_values() }) else {
            return None;
        };
        Some((key, value))
    }

    /// Read an indexed data property directly. Accessors and exotic objects still need [[Get]].
    #[inline(always)]
    pub(crate) fn try_get_indexed_property(&self, index: u32) -> Option<Value> {
        if self.may_interfere_with_indexed_property_access() {
            return None;
        }
        if let Some(element) = self.indexed_get(index) {
            return (!element.value.is_accessor()).then_some(element.value);
        }
        self.has_no_inherited_indices().then_some(Value::UNDEFINED)
    }

    /// [[Set]] of an element on the receiver itself where storage decides the result.
    /// Leave accessors, inherited properties and rejected stores to the full algorithm.
    pub(crate) fn try_set_indexed_property(&self, index: u32, value: Value) -> bool {
        if !self.has_no_inherited_indices() {
            return false;
        }
        let length = self.indexed_array_like_size();
        let attributes = if let Some(element) = self.indexed_get(index) {
            if !element.attributes.is_writable() || element.value.is_accessor() {
                return false;
            }
            element.attributes
        } else {
            if !self.extensible()
                || (index >= length && self.has_magical_length_property() && !self.has_writable_array_length())
            {
                return false;
            }
            DEFAULT_ATTRIBUTES
        };
        self.indexed_put(index, value, attributes);
        true
    }

    #[inline(always)]
    pub fn indexed_get(&self, index: u32) -> Option<ValueAndAttributes> {
        if index >= self.indexed_array_like_size() {
            return None;
        }
        match self.indexed_storage_kind() {
            IndexedStorageKind::None => None,
            IndexedStorageKind::Dictionary => self.indexed_dictionary().get(index),
            kind => {
                if index >= self.indexed_elements_capacity() {
                    return None;
                }
                let value = self.indexed_element(index);
                (!value.is_empty()).then_some(ValueAndAttributes::new(value, kind.dense_attributes()))
            }
        }
    }

    #[cold]
    fn indexed_put_into_dictionary(&self, index: u32, value: Value, attributes: PropertyAttributes) {
        let dictionary = self.indexed_dictionary();
        let old_size = dictionary.size();
        dictionary.put(self.vm(), index, value, attributes);
        if index >= self.indexed_array_like_size() {
            self.set_indexed_array_like_size_field(index.checked_add(1).expect("an array index is below u32::MAX"));
        }

        // Only adding an element can increase the density. A dictionary with any non-default
        // attributes cannot become dense, even when every slot is filled.
        let length = self.indexed_array_like_size() as usize;
        let size = dictionary.size();
        if size > old_size
            && dictionary.all_have_default_attributes()
            && are_dense_enough(size, length)
            && !self.is_ecmascript_function_object()
        {
            self.transition_to_dense(if size == length {
                IndexedStorageKind::Packed
            } else {
                IndexedStorageKind::Holey
            });
        }
    }

    /// Only consider switching to a dictionary when the elements have to grow. Counting the values in
    /// holey storage then takes linear time over a sequence of stores, since it grows by at least half.
    fn should_grow_as_dictionary(&self, index: u32) -> bool {
        let length = index as usize + 1;
        if index.saturating_sub(self.indexed_packed_element_count()) > SPARSE_ARRAY_HOLE_THRESHOLD {
            // NB: Avoid switching if the dictionary would immediately promote back to dense storage.
            return !are_dense_enough(self.indexed_real_size() + 1, length);
        }
        if self.indexed_storage_kind() != IndexedStorageKind::Holey {
            return false;
        }
        // Repeated small gaps can also make the elements sparse.
        let filled = self.indexed_real_size() + 1;
        length - filled > SPARSE_ARRAY_HOLE_THRESHOLD as usize && filled < length / SPARSE_ARRAY_DENSITY_RATIO
    }

    pub fn indexed_put(&self, index: u32, value: Value, attributes: PropertyAttributes) {
        let kind = self.indexed_storage_kind();
        if kind == IndexedStorageKind::Dictionary {
            self.indexed_put_into_dictionary(index, value, attributes);
            return;
        }

        // A single sealed element can become read-only independently of its neighbors.
        let needs_storage = index >= self.indexed_elements_capacity();
        if attributes != kind.dense_attributes()
            || self.is_ecmascript_function_object()
            || (needs_storage && self.should_grow_as_dictionary(index))
        {
            self.transition_to_dictionary(index);
            self.indexed_put_into_dictionary(index, value, attributes);
            return;
        }

        let length = self.indexed_array_like_size();
        let end = index.checked_add(1).expect("an array index is below u32::MAX");
        if needs_storage || kind == IndexedStorageKind::Shared {
            // OPTIMIZATION: An array that got its length first, like Array(n), mostly gets all its elements next.
            //               Make room for them at once, up to the largest size class.
            self.ensure_indexed_elements(end.max(length.min(value_storage::MAX_CELL_CAPACITY)));
        }

        // Filling the last slot of Array(n) can make it packed. Appending cannot fill an existing
        // hole, and counting the elements on every append would make growing a holey array quadratic.
        if value.is_empty() || index > length {
            self.indexed_storage_kind.set(kind.with_holes());
        } else if kind == IndexedStorageKind::None
            || (kind == IndexedStorageKind::Holey
                && end == length
                && self.indexed_element(index).is_empty()
                && self.indexed_real_size() + 1 == length as usize)
        {
            self.indexed_storage_kind.set(IndexedStorageKind::Packed);
        }
        self.set_indexed_element(index, value);
        if end > length {
            self.set_indexed_array_like_size_field(end);
        }
    }

    pub fn indexed_has(&self, index: u32) -> bool {
        match self.indexed_storage_kind() {
            IndexedStorageKind::None => false,
            IndexedStorageKind::Dictionary => self.indexed_dictionary().has_index(index),
            kind => {
                index < self.indexed_packed_element_count()
                    && (kind.is_packed() || !self.indexed_element(index).is_empty())
            }
        }
    }

    pub fn indexed_delete(&self, index: u32) {
        match self.indexed_storage_kind() {
            IndexedStorageKind::None => {}
            IndexedStorageKind::Dictionary => self.indexed_dictionary().remove(index),
            kind => {
                assert!(index < self.indexed_array_like_size());
                if index < self.indexed_elements_capacity() {
                    if kind == IndexedStorageKind::Shared {
                        self.copy_shared_elements(0);
                    }
                    self.set_indexed_element(index, Value::EMPTY);
                    self.indexed_storage_kind.set(kind.with_holes());
                }
            }
        }
    }

    pub fn set_indexed_array_like_size(&self, new_size: usize) -> bool {
        let old_size = self.indexed_array_like_size();
        let new_size = u32::try_from(new_size).expect("an array-like size fits in u32");
        let kind = self.indexed_storage_kind();
        if new_size > old_size {
            if kind == IndexedStorageKind::None {
                assert!(!self.is_ecmascript_function_object());
                self.make_room_for_indexed_storage();
            } else if kind == IndexedStorageKind::Shared {
                self.copy_shared_elements(0);
            }
            self.indexed_storage_kind.set(kind.with_holes());
            self.set_indexed_array_like_size_field(new_size);
        } else if new_size < old_size {
            if kind == IndexedStorageKind::Dictionary {
                let length = self.indexed_dictionary().truncate(old_size, new_size);
                self.set_indexed_array_like_size_field(length);
                return length == new_size;
            }
            // Sealed arrays with writable length can shrink only past trailing holes.
            if !kind.has_default_attributes()
                && let Some(last) = (new_size..self.indexed_packed_element_count())
                    .rev()
                    .find(|&index| !self.indexed_element(index).is_empty())
            {
                self.set_indexed_array_like_size_field(last + 1);
                return false;
            }
            self.truncate_indexed_elements(new_size);
        }
        true
    }

    /// NB: This has to leave every slot past the new size empty, except in shared storage. Code the JIT compiles can
    ///     read any slot below the capacity of private storage, and takes an empty one for a missing element.
    fn truncate_indexed_elements(&self, new_size: u32) {
        if self.indexed_storage_kind() == IndexedStorageKind::Shared {
            // A later write will copy only the prefix still in use.
            if new_size == 0 {
                self.free_indexed_elements();
            } else {
                self.set_indexed_array_like_size_field(new_size);
            }
            return;
        }
        // Return outgrown blocks after a substantial truncation. Leave room for ordinary fluctuations
        // in length without resizing on every push and pop.
        let capacity = self.indexed_elements_capacity();
        if capacity > value_storage::MAX_CELL_CAPACITY && new_size <= capacity / 3 {
            if new_size == 0 {
                self.free_indexed_elements();
                return;
            }
            self.resize_indexed_elements(new_size);
        } else {
            for index in new_size..self.indexed_array_like_size().min(capacity) {
                self.set_indexed_element(index, Value::EMPTY);
            }
        }
        self.set_indexed_array_like_size_field(new_size);
    }

    pub fn indexed_append(&self, value: Value, attributes: PropertyAttributes) {
        let index = self.indexed_array_like_size();
        // Appending a value to packed elements cannot create a gap or fill a hole.
        // An empty object can start packed too, unless it needs dictionary storage.
        let packed = match self.indexed_storage_kind() {
            IndexedStorageKind::Packed => true,
            IndexedStorageKind::None => index == 0 && !self.is_ecmascript_function_object(),
            _ => false,
        };
        if !packed || attributes != DEFAULT_ATTRIBUTES || value.is_empty() {
            self.indexed_put(index, value, attributes);
            return;
        }
        let new_size = index.checked_add(1).expect("the new length fits in u32");
        if index >= self.indexed_elements_capacity() {
            if self.indexed_storage_kind() == IndexedStorageKind::None {
                self.make_room_for_indexed_storage();
                self.indexed_storage_kind.set(IndexedStorageKind::Packed);
            }
            // Start growing an empty array or a one-element literal with room
            // for four values. No storage this small needs an explicit release.
            if index <= 1 {
                let heap = self.vm().heap();
                let elements = if index == 0 {
                    value_storage::allocate_with_values(heap, 4, &[value], Value::EMPTY)
                } else {
                    value_storage::allocate_with_values(heap, 4, &[self.indexed_element(0), value], Value::EMPTY)
                };
                value_storage::install(&self.indexed_elements, elements);
                self.set_indexed_array_like_size_field(new_size);
                return;
            }
            self.resize_indexed_elements(new_size);
        }
        self.set_indexed_element(index, value);
        self.set_indexed_array_like_size_field(new_size);
    }

    /// Object.assign overwrites the corresponding indices and leaves any remaining elements alone.
    fn assign_packed_elements(&self, values: &[Value]) {
        if values.is_empty() {
            return;
        }
        let count = u32::try_from(values.len()).expect("source elements fit in u32");
        if self.indexed_storage_kind() == IndexedStorageKind::None {
            let elements = value_storage::allocate_with_values(self.vm().heap(), count, values, Value::EMPTY);
            self.adopt_indexed_elements(elements);
            self.indexed_storage_kind.set(IndexedStorageKind::Packed);
            self.set_indexed_array_like_size_field(count);
            return;
        }
        let size = self.indexed_array_like_size().max(count);
        self.ensure_indexed_elements(size);
        let elements = self.indexed_elements.get();
        // SAFETY: The target has room and the source is a distinct object.
        unsafe {
            core::ptr::copy_nonoverlapping(values.as_ptr(), elements, values.len());
            value_storage::remember_range(elements, values.len());
        }
        self.set_indexed_array_like_size_field(size);
    }

    /// Replace the elements of a distinct result object with a slice of dense storage.
    pub(crate) fn set_dense_slice(&self, source: &Object, start: u32, count: u32) {
        assert!(!core::ptr::eq(self, source));
        // NB: Unallocated indices are holes. Only copy the part of the range that has storage.
        // SAFETY: Replacing the result's storage cannot change the source.
        unsafe {
            source.with_dense_elements(|values| {
                let tail = &values[(start as usize).min(values.len())..];
                let slice = &tail[..(count as usize).min(tail.len())];
                self.copy_indexed_property_elements(slice);
                // Copy the holes even when the source has sealed or frozen elements.
                if !slice.is_empty() && !source.indexed_storage_kind().is_packed() {
                    self.indexed_storage_kind.set(IndexedStorageKind::Holey);
                }
            });
        }
        self.set_indexed_array_like_size(count as usize);
    }

    pub fn indexed_append_dense_elements_of(&self, source: &Object) {
        self.append_dense_elements(
            source.indexed_array_like_size(),
            source.indexed_storage_kind(),
            |destination| {
                // SAFETY: Even in a self-append, the destination starts past the old elements.
                unsafe { source.with_dense_elements(|values| destination.copy_from_slice(values)) };
            },
        );
    }

    pub(crate) fn dense_elements_contain_objects(&self) -> bool {
        // OPTIMIZATION: Without an early exit the compiler can check several tags at once.
        // SAFETY: Reading the value tags cannot mutate the storage.
        unsafe {
            self.with_dense_elements(|values| values.iter().fold(false, |found, value| found | value.is_object()))
        }
    }

    /// Append the present elements of dense storage, skipping holes.
    pub(crate) fn append_present_elements(&self, source: &Object) {
        let count = source.indexed_real_size() as u32;
        self.append_dense_elements(count, IndexedStorageKind::Packed, |destination| {
            // SAFETY: Even in a self-append, the destination starts past the old elements.
            unsafe {
                source.with_dense_elements(|values| {
                    if values.len() == destination.len() {
                        destination.copy_from_slice(values);
                    } else {
                        let present = values.iter().filter(|value| !value.is_empty());
                        for (slot, &value) in destination.iter_mut().zip(present) {
                            *slot = value;
                        }
                    }
                });
            }
        });
    }

    fn append_dense_elements(&self, count: u32, kind: IndexedStorageKind, copy: impl FnOnce(&mut [Value])) {
        if count == 0 {
            return;
        }
        assert_ne!(self.indexed_storage_kind(), IndexedStorageKind::Dictionary);
        let old_size = self.indexed_array_like_size();
        let new_size = old_size.checked_add(count).expect("the new length fits in u32");
        self.ensure_indexed_elements(new_size);

        // SAFETY: The new slots are allocated and initialized. The copies above
        // run no user code, cannot collect and do not resize the array.
        unsafe {
            let start = self.indexed_elements.get().add(old_size as usize);
            copy(ak::slice_from_raw_parts_mut(start, count as usize));
            value_storage::remember_range(start, count as usize);
        }
        if !kind.is_packed() || self.indexed_storage_kind() == IndexedStorageKind::Holey {
            self.indexed_storage_kind.set(IndexedStorageKind::Holey);
        } else {
            self.indexed_storage_kind.set(IndexedStorageKind::Packed);
        }
        self.set_indexed_array_like_size_field(new_size);
    }

    /// Move a range of dense elements, preserving holes even where the ranges overlap.
    #[inline]
    pub(crate) fn copy_indexed_elements_within(&self, range: Range<u32>, to: u32) {
        if range.is_empty() {
            return;
        }
        if self.indexed_storage_kind() == IndexedStorageKind::Shared {
            self.copy_shared_elements(0);
        }
        let count = self.indexed_packed_element_count();
        let to = to as usize;
        // SAFETY: The count is within the buffer and copy_within checks both ranges.
        //         Moving the elements runs no code and cannot collect garbage.
        unsafe {
            let elements = ak::slice_from_raw_parts_mut(self.indexed_elements.get(), count as usize);
            elements.copy_within(range.start as usize..range.end as usize, to);
            value_storage::remember_range(elements[to..].as_ptr(), range.len());
        }
    }

    pub fn indexed_take_first(&self) -> ValueAndAttributes {
        let length = self.indexed_array_like_size();
        assert!(length > 0);
        if self.indexed_storage_kind() == IndexedStorageKind::Dictionary {
            let result = self.indexed_dictionary().take_first(self.vm());
            self.set_indexed_array_like_size_field(length - 1);
            return result;
        }

        if self.indexed_storage_kind() == IndexedStorageKind::None {
            self.set_indexed_array_like_size_field(self.indexed_array_like_size() - 1);
            return ValueAndAttributes::default();
        }

        if self.indexed_storage_kind() == IndexedStorageKind::Shared {
            self.copy_shared_elements(0);
        }
        let available_elements = self.indexed_packed_element_count();
        let first = if available_elements > 0 {
            self.indexed_element(0)
        } else {
            Value::EMPTY
        };

        self.copy_indexed_elements_within(1..available_elements, 0);

        let new_size = self.indexed_array_like_size() - 1;
        if available_elements > 0 && available_elements <= new_size {
            // The first hole beyond the buffer has shifted into its last slot.
            self.set_indexed_element(available_elements - 1, Value::EMPTY);
        }
        self.truncate_indexed_elements(new_size);

        ValueAndAttributes::new(first, self.indexed_storage_kind().dense_attributes())
    }

    pub fn indexed_take_last(&self) -> ValueAndAttributes {
        assert!(self.indexed_array_like_size() > 0);
        let new_size = self.indexed_array_like_size() - 1;
        let last = self.indexed_get(new_size).unwrap_or_default();
        if self.indexed_storage_kind() == IndexedStorageKind::Dictionary {
            self.indexed_dictionary().remove(new_size);
            self.set_indexed_array_like_size_field(new_size);
        } else {
            self.truncate_indexed_elements(new_size);
        }
        last
    }

    pub fn indexed_real_size(&self) -> usize {
        match self.indexed_storage_kind() {
            IndexedStorageKind::None => 0,
            IndexedStorageKind::Packed
            | IndexedStorageKind::Shared
            | IndexedStorageKind::Sealed
            | IndexedStorageKind::Frozen => self.indexed_packed_element_count() as usize,
            IndexedStorageKind::Holey | IndexedStorageKind::HoleySealed | IndexedStorageKind::HoleyFrozen => {
                self.count_non_empty_elements()
            }
            IndexedStorageKind::Dictionary => self.indexed_dictionary().size(),
        }
    }

    // Keep the vectorized loop out of the common packed and empty cases.
    #[inline(never)]
    fn count_non_empty_elements(&self) -> usize {
        // Count holes so the vectorized loop can accumulate comparison masks directly.
        let count = self.indexed_packed_element_count();
        count as usize
            - (0..count)
                .filter(|&index| self.indexed_element(index).is_empty())
                .count()
    }

    /// Count enumerable indices and check that listing the requested properties
    /// cannot run user code. A typed array supplies its current view instead of
    /// indexed storage. Inspect each dictionary entry only once.
    #[inline(always)]
    pub(crate) fn enumerable_indices<const READ_VALUES: bool>(&self) -> Option<(usize, Option<&TypedArrayBase>)> {
        if !self.enumerable_own_properties_are_in_storage() {
            let view = if READ_VALUES {
                self.typed_array_for_value_enumeration()?
            } else {
                self.typed_array_for_enumeration()?
            };
            return Some((view.length_or_zero(), Some(view)));
        }
        if READ_VALUES && !self.can_read_named_values_directly() {
            return None;
        }
        let count = if self.indexed_storage_kind() == IndexedStorageKind::Dictionary {
            self.indexed_dictionary().enumerable_count::<READ_VALUES>()?
        } else {
            self.indexed_real_size()
        };
        Some((count, None))
    }

    /// If there are as many enumerable indices as the array-like size, each index is exactly
    /// its slot in the output, even for dictionaries.
    pub(crate) fn copy_dense_indexed_values(&self, values: &mut [Value]) -> bool {
        if values.len() != self.indexed_array_like_size() as usize {
            return false;
        }
        match self.indexed_storage_kind() {
            kind if kind.is_packed() => {
                // SAFETY: Only the new storage is written to and the copy cannot run code.
                unsafe { self.with_dense_elements(|source| values.copy_from_slice(source)) };
            }
            IndexedStorageKind::Dictionary => {
                self.indexed_dictionary().for_each(|index, entry| {
                    debug_assert!(entry.attributes.is_enumerable() && !entry.value.is_accessor());
                    values[index as usize] = entry.value;
                });
            }
            _ => return false,
        }
        true
    }

    /// Visit own indices in ascending order without running user code. Only dictionaries need sorting.
    pub(crate) fn for_each_indexed_property(&self, mut visit: impl FnMut(u32, ValueAndAttributes)) {
        if self.indexed_storage_kind() == IndexedStorageKind::Dictionary {
            for (index, entry) in self.indexed_dictionary().entries_in_order(false) {
                visit(index, entry);
            }
            return;
        }

        let attributes = self.indexed_storage_kind().dense_attributes();
        for index in 0..self.indexed_packed_element_count() {
            let value = self.indexed_element(index);
            if !value.is_empty() {
                visit(index, ValueAndAttributes::new(value, attributes));
            }
        }
    }

    pub fn indexed_indices(&self) -> Vec<u32> {
        match self.indexed_storage_kind() {
            IndexedStorageKind::None => Vec::new(),
            kind if kind.is_packed() => (0..self.indexed_packed_element_count()).collect(),
            IndexedStorageKind::Dictionary => {
                let mut indices = Vec::with_capacity(self.indexed_dictionary().size());
                self.indexed_dictionary().for_each(|index, _| indices.push(index));
                indices.sort_unstable();
                indices
            }
            _ => (0..self.indexed_packed_element_count())
                .filter(|&index| !self.indexed_element(index).is_empty())
                .collect(),
        }
    }

    /// Sets up packed storage for the caller to fill with `length` elements. For a length of zero,
    /// drops any previous storage and returns None.
    fn initialize_indexed_storage(&self, length: usize) -> Option<*mut Value> {
        self.free_indexed_elements();
        let size = u32::try_from(length).expect("an array-like size fits in u32");
        if size == 0 {
            return None;
        }

        self.indexed_storage_kind.set(IndexedStorageKind::Packed);
        self.set_indexed_array_like_size_field(size);
        let elements = self.allocate_indexed_elements(size);
        self.adopt_indexed_elements(elements);
        Some(elements)
    }

    /// Gives an object that is not in the heap yet its elements.
    pub(crate) fn set_elements_before_allocation(&self, elements: NewElements) {
        debug_assert!(self.indexed_storage_kind() == IndexedStorageKind::None && !self.shape().is_prototype_shape());
        self.indexed_storage_kind.set(elements.kind);
        self.indexed_array_like_size.set(elements.count);
        self.indexed_elements.set(elements.values);
    }

    /// Adopt freshly filled storage on an object that is already in the
    /// heap. Installing the buffer records the write to the owner.
    pub(crate) fn replace_indexed_elements(&self, elements: NewElements) {
        self.free_indexed_elements();
        if elements.count != 0 {
            self.indexed_storage_kind.set(elements.kind);
            self.set_indexed_array_like_size_field(elements.count);
            self.adopt_indexed_elements(elements.values);
        }
    }

    fn copy_indexed_property_elements(&self, values: &[Value]) {
        let Some(elements) = self.initialize_indexed_storage(values.len()) else {
            return;
        };
        // SAFETY: The new storage has room for the values and is separate from them.
        unsafe { core::ptr::copy_nonoverlapping(values.as_ptr(), elements, values.len()) };
    }

    /// Initialize consecutive indexed properties from a list known to have no holes.
    pub(crate) fn set_packed_indexed_property_elements(&self, values: &[Value]) {
        debug_assert!(!values.contains(&Value::EMPTY));
        self.copy_indexed_property_elements(values);
    }

    /// Initialize consecutive indexed properties from an iterator. An empty value represents a hole.
    pub fn set_indexed_property_elements_from(&self, values: impl ExactSizeIterator<Item = Value>) {
        if self.initialize_indexed_storage(values.len()).is_none() {
            return;
        }
        let mut has_holes = false;
        for (index, value) in values.enumerate() {
            has_holes |= value.is_empty();
            self.set_indexed_element(index as u32, value);
        }
        if has_holes {
            self.indexed_storage_kind.set(IndexedStorageKind::Holey);
        }
    }

    /// Fill a range of existing elements, or replace the entire buffer for a whole-array fill.
    pub(crate) fn try_fill_indexed_elements(&self, range: Range<u32>, value: Value) -> bool {
        let length = self.indexed_array_like_size();
        let whole_array = range == (0..length);
        assert!(range.end <= length && !range.is_empty() && !value.is_empty());
        let needs_storage =
            self.indexed_storage_kind() == IndexedStorageKind::Shared || self.indexed_elements_capacity() < range.end;
        let elements = if needs_storage {
            // NB: A holey array can have billions of elements without any backing storage. Limit
            //     the amount we allocate up front for it to 128 MiB of values.
            const MAX_FILL_CAPACITY: u32 = 1 << 24;
            if !whole_array || length > MAX_FILL_CAPACITY {
                return false;
            }
            self.initialize_indexed_storage(length as usize)
                .expect("a nonempty array")
        } else {
            self.indexed_elements.get()
        };
        // SAFETY: Both new and existing storage have room through range.end. Fresh storage
        //         is young, and installing it already dirtied the owner's card.
        unsafe {
            let values = ak::slice_from_raw_parts_mut(elements.add(range.start as usize), range.len());
            values.fill(value);
            if value.is_cell() && !needs_storage {
                value_storage::remember_range(values.as_ptr(), values.len());
            }
        }
        if whole_array {
            self.indexed_storage_kind.set(IndexedStorageKind::Packed);
        }
        true
    }

    /// Replaces the indexed storage with `size` packed undefined elements, which the caller overwrites with
    /// set_packed_indexed_element().
    pub fn set_indexed_property_elements_to_undefined(&self, size: u32) {
        let Some(elements) = self.initialize_indexed_storage(size as usize) else {
            return;
        };
        for index in 0..size as usize {
            // SAFETY: The index is within the new buffer.
            unsafe { elements.add(index).write(Value::UNDEFINED) };
        }
    }

    /// The elements of the packed storage, in a rooted list.
    pub fn indexed_packed_elements<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, Value> {
        self.indexed_packed_elements_prefix(vm, self.indexed_packed_elements_span_size())
    }

    /// The first `count` elements of the packed storage, at most as many as its span has, in a rooted list.
    pub fn indexed_packed_elements_prefix<'vm>(&self, vm: &'vm Vm, count: u32) -> MarkedVec<'vm, Value> {
        let count = count.min(self.indexed_packed_elements_span_size());
        let elements = MarkedVec::new(vm);
        // SAFETY: Copying the elements runs no code.
        unsafe {
            self.with_dense_elements(|values| elements.extend_from_slice(&values[..count as usize]));
        }
        elements
    }

    /// The number of elements in the span of packed storage, which only packed storage has.
    pub fn indexed_packed_elements_span_size(&self) -> u32 {
        assert!(self.indexed_storage_kind().is_packed());
        self.indexed_packed_element_count()
    }

    /// All allocated dense elements up to the array-like size, including holes.
    ///
    /// # Safety
    /// The caller must not let the object or its storage move or be written to while reading the slice.
    #[inline]
    pub(crate) unsafe fn dense_indexed_values(&self) -> &[Value] {
        let count = self.indexed_packed_element_count();
        if count == 0 {
            return &[];
        }
        // SAFETY: The count fits the storage and the caller keeps it live and unchanged.
        unsafe { ak::slice_from_raw_parts(self.indexed_elements.get(), count as usize) }
    }

    /// Visit the allocated part of dense storage. Empty values represent holes.
    ///
    /// # Safety
    /// `visit` must not modify the borrowed elements or resize the storage, even indirectly.
    #[inline]
    pub(crate) unsafe fn with_dense_elements<R>(&self, visit: impl FnOnce(&[Value]) -> R) -> R {
        assert_ne!(self.indexed_storage_kind(), IndexedStorageKind::Dictionary);
        // SAFETY: The caller keeps the elements unchanged throughout the visit.
        visit(unsafe { self.dense_indexed_values() })
    }

    /// Calls `change` with the allocated elements of dense storage to change in place, and remembers them all for the
    /// next collection afterwards, as `change` writes them without barriers.
    ///
    /// # Safety
    /// `change` must not run code that could read or write the indexed storage of the object, and must not collect
    /// garbage.
    pub(crate) unsafe fn change_indexed_dense_elements<R>(&self, change: impl FnOnce(&mut [Value]) -> R) -> R {
        if self.indexed_storage_kind() == IndexedStorageKind::Shared {
            self.copy_shared_elements(0);
        }
        let count = self.indexed_packed_element_count();
        if count == 0 {
            return change(&mut []);
        }
        let elements = self.indexed_elements.get();
        // SAFETY: The count is within the elements buffer, which nothing else reads or writes while `change` runs.
        let result = change(unsafe { ak::slice_from_raw_parts_mut(elements, count as usize) });
        // SAFETY: The elements are in the storage of this live object.
        unsafe { value_storage::remember_range(elements, count as usize) };
        result
    }

    /// Copies the first elements of packed storage into `destination`.
    pub fn copy_indexed_packed_elements(&self, destination: &mut [Value]) {
        self.copy_indexed_packed_elements_from(0, destination);
    }

    /// Copies a range of packed elements without holding a borrow of the backing store.
    #[inline]
    pub(crate) fn copy_indexed_packed_elements_from(&self, start: u32, destination: &mut [Value]) {
        let count = self.indexed_packed_elements_span_size();
        assert!(start <= count && destination.len() <= (count - start) as usize);
        for (index, element) in destination.iter_mut().enumerate() {
            *element = self.indexed_element(start + index as u32);
        }
    }

    /// Writes one element of packed storage in place.
    pub fn set_packed_indexed_element(&self, index: u32, value: Value) {
        if self.indexed_storage_kind() == IndexedStorageKind::Shared {
            self.copy_shared_elements(0);
        }
        assert!(self.indexed_storage_kind() == IndexedStorageKind::Packed);
        assert!(index < self.indexed_packed_element_count());
        self.set_indexed_element(index, value);
    }

    /// Move the tail of a dense array and insert items from outside its storage.
    /// The caller has ruled out observable property operations. Iterating over items must not run JS or collect.
    #[inline]
    pub(crate) fn splice_indexed_elements(
        &self,
        start: u32,
        delete_count: u32,
        items: impl ExactSizeIterator<Item = Value>,
    ) {
        if self.indexed_storage_kind() == IndexedStorageKind::None {
            assert!(self.indexed_array_like_size() == 0 && !self.is_ecmascript_function_object());
            if items.len() == 0 {
                return;
            }
            self.make_room_for_indexed_storage();
            self.indexed_storage_kind.set(IndexedStorageKind::Packed);
        }
        assert_ne!(self.indexed_storage_kind(), IndexedStorageKind::Dictionary);
        let old_size = self.indexed_array_like_size();
        let capacity = self.indexed_elements_capacity();
        assert!(old_size <= capacity);
        assert!(start <= old_size && delete_count <= old_size - start);
        let item_count = items.len();
        let new_size = u32::try_from(u64::from(old_size - delete_count) + item_count as u64)
            .expect("the caller checked the new array length");
        if new_size > capacity || self.indexed_storage_kind() == IndexedStorageKind::Shared {
            self.ensure_indexed_elements(new_size);
        }
        let elements = self.indexed_elements.get();
        // SAFETY: The storage is initialized to capacity. The items come from the caller,
        //         and no other code accesses the elements while we move and replace them.
        let values = unsafe { ak::slice_from_raw_parts_mut(elements, old_size.max(new_size) as usize) };
        let start = start as usize;
        // OPTIMIZATION: Replacing as many elements as we remove leaves the tail and its GC cards untouched.
        let end = if new_size == old_size {
            start + item_count
        } else {
            values.copy_within(start + delete_count as usize..old_size as usize, start + item_count);
            new_size as usize
        };
        let changed = &mut values[start..end];
        for (slot, item) in changed.iter_mut().zip(items) {
            *slot = item;
        }
        // SAFETY: All writes are within the changed range.
        unsafe { value_storage::remember_range(changed.as_ptr(), changed.len()) };
        if new_size < old_size {
            self.truncate_indexed_elements(new_size);
        } else {
            self.set_indexed_array_like_size_field(new_size);
        }
    }
}

fn create_data_property_for_set(
    vm: &Vm,
    receiver: &Object,
    property_key: &PropertyKey,
    value: Value,
    cacheable_metadata: Option<&mut CacheableSetPropertyMetadata>,
) -> ThrowCompletionOr<SetResult> {
    let mut new_property_offset = None;
    let succeeded = if receiver.has_ordinary_property_methods() && receiver.extensible() {
        // OPTIMIZATION: With the ordinary internal methods, CreateDataProperty of a property that an extensible object
        //               does not have adds it.
        new_property_offset =
            receiver.storage_add(vm, property_key, ValueAndAttributes::new(value, DEFAULT_ATTRIBUTES));
        true
    } else {
        let no_existing_descriptor = None;
        receiver.create_data_property(
            vm,
            property_key,
            value,
            Some(&mut new_property_offset),
            Some(&no_existing_descriptor),
        )?
    };
    if let Some(cacheable_metadata) = cacheable_metadata
        && let Some(new_property_offset) = new_property_offset
        && !receiver.shape().is_dictionary()
        && !receiver.requires_slow_add_own_property()
    {
        assert!(!property_key.is_number());
        *cacheable_metadata = CacheableSetPropertyMetadata {
            r#type: CacheableSetPropertyMetadataType::AddOwnProperty,
            property_offset: Some(new_property_offset),
            prototype: receiver.shape().prototype(),
            ..Default::default()
        };
    }
    if !succeeded && receiver.ordinary_extensibility() == Some(false) {
        return Ok(SetResult::RefusedForNonExtensibleObject);
    }
    Ok(succeeded.into())
}

impl Object {
    /// Whether the object was allocated as a `T`.
    pub fn is<T: GcCell + Extends<Object>>(&self) -> bool {
        self.class().is_class_of::<T>()
    }
}
