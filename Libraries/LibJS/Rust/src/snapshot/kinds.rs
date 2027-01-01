/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The kinds of cells that a file can have.

use core::any::TypeId;

use libsnapshot_rust::stream::{ByteReader, ByteWriter};
use libsnapshot_rust::{AnyCell, Kind, Loader, Refusal, Rule, Snapshot, Writer};

use super::embedder::EmbedderWithPage;
use super::frames::KEYS_OF_FOR_IN_LOOP;
use super::object::{make_array, make_object, make_object_with_root_shape};
use super::primitives::{self, BIGINT, GLOBAL_ENVIRONMENT, REALM, STRING, SYMBOL};
use super::{RealmLoader, RealmWriter, builtins, code};
use crate::gc::class::{Extends, GcCell, class_of};
use crate::gc::class_id::ClassId;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::environment::{Environment, PrivateEnvironment};
use crate::layout::object::Object;
use crate::runtime::abstract_operations::DisposeSynchronously;
use crate::runtime::aggregate_error::AggregateError;
use crate::runtime::arguments_object::ArgumentsObject;
use crate::runtime::array::Array;
use crate::runtime::array_buffer::ArrayBuffer;
use crate::runtime::array_iterator::ArrayIterator;
use crate::runtime::async_disposable_stack::AsyncDisposableStack;
use crate::runtime::async_disposable_stack_prototype::{DisposeAdoptedAsync, DisposeAwaited, DisposeRejected};
use crate::runtime::async_from_sync_iterator::AsyncFromSyncIterator;
use crate::runtime::async_from_sync_iterator_prototype::{CloseIterator, Unwrap};
use crate::runtime::async_function_driver_wrapper::AsyncFunctionDriverWrapper;
use crate::runtime::async_generator::{AsyncGenerator, ReturnAwaited, ReturnRejected};
use crate::runtime::async_iterator_prototype::UnwrapDisposed;
use crate::runtime::big_int_object::BigIntObject;
use crate::runtime::boolean_object::BooleanObject;
use crate::runtime::bound_function::BoundFunction;
use crate::runtime::data_view::DataView;
use crate::runtime::date::Date;
use crate::runtime::disposable_resource_stack::DisposableResourceStack;
use crate::runtime::disposable_stack::DisposableStack;
use crate::runtime::disposable_stack_prototype::DisposeAdopted;
use crate::runtime::ecmascript_function_object::{EcmascriptFunctionObject, EcmascriptFunctionObjectWithRareData};
use crate::runtime::error::{
    Error, EvalError, InternalError, RangeError, ReferenceError, SyntaxError, TypeError, URIError,
};
use crate::runtime::finalization_registry::FinalizationRegistry;
use crate::runtime::generator_object::GeneratorObject;
use crate::runtime::intl::collator::Collator;
use crate::runtime::intl::collator_compare_function::CollatorCompareFunction;
use crate::runtime::intl::date_time_format::DateTimeFormat;
use crate::runtime::intl::date_time_format_function::DateTimeFormatFunction;
use crate::runtime::intl::display_names::DisplayNames;
use crate::runtime::intl::duration_format::DurationFormat;
use crate::runtime::intl::list_format::ListFormat;
use crate::runtime::intl::locale::Locale;
use crate::runtime::intl::number_format::NumberFormat;
use crate::runtime::intl::number_format_function::NumberFormatFunction;
use crate::runtime::intl::plural_rules::PluralRules;
use crate::runtime::intl::relative_time_format::RelativeTimeFormat;
use crate::runtime::intl::segment_iterator::SegmentIterator;
use crate::runtime::intl::segmenter::Segmenter;
use crate::runtime::intl::segments::Segments;
use crate::runtime::iterator::{Iterator, IteratorRecord};
use crate::runtime::iterator_constructor::{ConcatIterator, ZipIterator};
use crate::runtime::iterator_helper::IteratorHelper;
use crate::runtime::iterator_prototype::{FlatMapIterator, WindowsIterator};
use crate::runtime::job_callback::JobCallback;
use crate::runtime::map::Map;
use crate::runtime::map_iterator::MapIterator;
use crate::runtime::module::Module;
use crate::runtime::module_namespace_object::ModuleNamespaceObject;
use crate::runtime::native_function::{NativeFunction, kind_of_closures};
use crate::runtime::number_object::NumberObject;
use crate::runtime::object_environment::ObjectEnvironment;
use crate::runtime::promise::Promise;
use crate::runtime::promise_capability::{CapabilitiesExecutor, PromiseCapability, ResolvingFunctions};
use crate::runtime::promise_combinator::{PromiseCombinator, PromiseResolvingElementFunction};
use crate::runtime::promise_prototype::{Finally, FinallyContinuation};
use crate::runtime::promise_resolving_function::PromiseResolvingFunction;
use crate::runtime::proxy_constructor::Revoker;
use crate::runtime::proxy_object::ProxyObject;
use crate::runtime::raw_json_object::RawJSONObject;
use crate::runtime::regexp_object::RegExpObject;
use crate::runtime::regexp_string_iterator::RegExpStringIterator;
use crate::runtime::set::Set;
use crate::runtime::set_iterator::SetIterator;
use crate::runtime::string_iterator::StringIterator;
use crate::runtime::string_object::StringObject;
use crate::runtime::suppressed_error::SuppressedError;
use crate::runtime::symbol_object::SymbolObject;
use crate::runtime::temporal::duration::Duration;
use crate::runtime::temporal::instant::Instant;
use crate::runtime::temporal::plain_date::PlainDate;
use crate::runtime::temporal::plain_date_time::PlainDateTime;
use crate::runtime::temporal::plain_month_day::PlainMonthDay;
use crate::runtime::temporal::plain_time::PlainTime;
use crate::runtime::temporal::plain_year_month::PlainYearMonth;
use crate::runtime::temporal::zoned_date_time::ZonedDateTime;
use crate::runtime::typed_array::{
    self, BigInt64Array, BigUint64Array, Float16Array, Float32Array, Float64Array, Int8Array, Int16Array, Int32Array,
    Uint8Array, Uint8ClampedArray, Uint16Array, Uint32Array, make_loaded_typed_array,
};
use crate::runtime::weak_map::WeakMap;
use crate::runtime::weak_ref::WeakRef;
use crate::runtime::weak_set::WeakSet;
use crate::script::Script;

/// A kind of cells that other cells need as they are made, and not just to refer to them: a name has to be there for the
/// properties that have it, and a Map finds its keys by what is in them. So the file has what such cells are made from,
/// their heads, before all records.
pub struct KindWithHead {
    pub kind: &'static Kind,
    pub write_head: fn(Gc<CellHeader>, &RealmWriter<'_>, &mut ByteWriter),
    pub make: for<'a> fn(&RealmLoader<'a>, &mut ByteReader<'a>) -> Result<Gc<CellHeader>, Refusal>,
}

/// In the order in which the loader makes their cells.
static KINDS_WITH_HEADS: &[KindWithHead] = &[
    primitives::REALM_WITH_HEAD,
    primitives::STRING_WITH_HEAD,
    primitives::SYMBOL_WITH_HEAD,
    primitives::BIGINT_WITH_HEAD,
    primitives::GLOBAL_ENVIRONMENT_WITH_HEAD,
    builtins::BUILTIN_WITH_HEAD,
    code::FUNCTION_CODE_WITH_HEAD,
    code::DECLARATIVE_ENVIRONMENT_WITH_HEAD,
    code::FUNCTION_ENVIRONMENT_WITH_HEAD,
    code::MODULE_ENVIRONMENT_WITH_HEAD,
    code::SOURCE_TEXT_MODULE_WITH_HEAD,
];

pub fn kinds_with_heads(embedder: Option<EmbedderWithPage>) -> impl core::iter::Iterator<Item = &'static KindWithHead> {
    let of_embedder = embedder.map_or(&[][..], |embedder| embedder.embedder.kinds_with_heads);
    KINDS_WITH_HEADS.iter().chain(of_embedder)
}

/// The place of a kind among those with heads.
pub fn place_among_heads(kind: &'static Kind, embedder: Option<EmbedderWithPage>) -> Option<usize> {
    kinds_with_heads(embedder).position(|other| other.kind == kind)
}

pub fn header(cell: AnyCell) -> Gc<CellHeader> {
    // SAFETY: Every cell that this library gives to a writer or a loader starts with a header.
    unsafe { Gc::from_non_null(cell.cast()) }
}

/// Has the path of a refusal start with the file of a module, if the cell is one.
pub fn name_module(cell: AnyCell, writer: &mut Writer<'_>) {
    if let Some(module) = header(cell).downcast::<Module>() {
        writer.name_cell(|| format!("module {}", module.filename()));
    }
}

/// The kind of the objects that are values of T.
pub const fn object_kind<T: Snapshot + GcCell + Extends<Object>>() -> Kind {
    Kind::of::<T>(make_object::<T>)
}

/// A cell that is no object, and has no state yet.
#[allow(clippy::unnecessary_wraps, reason = "the other kinds can refuse a cell")]
fn make_cell<T: GcCell>(loader: &mut Loader<'_>) -> Result<AnyCell, Refusal> {
    // SAFETY: Each T starts with its header.
    let cell = unsafe {
        let write_header = |storage: *mut T| storage.cast::<CellHeader>().write(CellHeader::for_class(T::CLASS));
        RealmLoader::of(loader).allocate_cell::<T>(write_header)
    };
    Ok(cell.as_non_null().cast())
}

#[allow(clippy::unnecessary_wraps, reason = "the other kinds can refuse a cell")]
fn make_object_environment(loader: &mut Loader<'_>) -> Result<AnyCell, Refusal> {
    // SAFETY: An object environment starts with its environment.
    let cell = unsafe {
        let write_environment = |storage: *mut ObjectEnvironment| {
            storage
                .cast::<Environment>()
                .write(Environment::new(ObjectEnvironment::CLASS, None, false));
        };
        RealmLoader::of(loader).allocate_cell(write_environment)
    };
    Ok(cell.as_non_null().cast())
}

fn make_proxy(loader: &mut Loader<'_>) -> Result<AnyCell, Refusal> {
    let RealmLoader { vm, realm, .. } = RealmLoader::of(loader);
    let root_shape = realm.intrinsics().proxy_object_shape(vm);
    make_object_with_root_shape::<ProxyObject>(loader, root_shape)
}

/// A kind of native functions that captured something. They all have the same class.
struct KindOfClosures {
    type_of_steps: fn() -> TypeId,
    kind: Kind,
}

macro_rules! kinds_of_closures {
    ($($steps:ident),* $(,)?) => {
        static KINDS_OF_CLOSURES: &[KindOfClosures] = &[$(KindOfClosures {
            type_of_steps: TypeId::of::<$steps>,
            kind: kind_of_closures::<$steps>(stringify!($steps)),
        }),*];
    };
}

kinds_of_closures! {
    CapabilitiesExecutor,
    CloseIterator,
    DisposeAdopted,
    DisposeAdoptedAsync,
    DisposeAwaited,
    DisposeRejected,
    DisposeSynchronously,
    Finally,
    FinallyContinuation,
    ReturnAwaited,
    ReturnRejected,
    Revoker,
    Unwrap,
    UnwrapDisposed,
}

/// What becomes of a cell that is not a built-in object.
pub fn rule_of_cell(cell: Gc<CellHeader>) -> Rule {
    let kind = match class_of(cell).id {
        ClassId::CapturingNativeFunction => kind_of_closure(cell),
        class => kind_of_class(class),
    };
    Rule::Written(kind.unwrap_or(&UNKNOWN))
}

/// Whether only an embedder knows what a cell of the class is.
pub fn is_class_of_embedder(class: ClassId) -> bool {
    matches!(
        class,
        ClassId::EmbedderCell | ClassId::HostObject | ClassId::HostFunction | ClassId::HostArray
    )
}

fn kind_of_closure(cell: Gc<CellHeader>) -> Option<&'static Kind> {
    let function = cell.downcast::<Object>()?;
    let steps = NativeFunction::type_of_steps(&function)?;
    let mut kinds = KINDS_OF_CLOSURES.iter();
    Some(&kinds.find(|kind| (kind.type_of_steps)() == steps)?.kind)
}

macro_rules! kinds {
    (
        with_heads { $($($class_with_head:ident)|+ => $kind_with_head:expr,)* }
        without_heads { $($($class:ident)|+ => $kind:expr,)* }
    ) => {
        fn kind_of_class(class: ClassId) -> Option<&'static Kind> {
            match class {
                $($(ClassId::$class_with_head)|+ => Some($kind_with_head),)*
                $($(ClassId::$class)|+ => {
                    static KIND: Kind = $kind;
                    Some(&KIND)
                })*
                _ => None,
            }
        }

        const CLASSES_WITHOUT_HEADS: &[ClassId] = &[$([$(ClassId::$class),+][0]),*];
    };
}

kinds! {
    with_heads {
        Realm => &REALM,
        PrimitiveString | RopeString | Substring | InlineString | InlineString16 | InlineString48 | InlineString64
            | InlineString128 => &STRING,
        Symbol => &SYMBOL,
        BigInt => &BIGINT,
        GlobalEnvironment => &GLOBAL_ENVIRONMENT,
        SharedFunctionInstanceData => &code::FUNCTION_CODE,
        DeclarativeEnvironment => &code::DECLARATIVE_ENVIRONMENT,
        FunctionEnvironment => &code::FUNCTION_ENVIRONMENT,
        ModuleEnvironment => &code::MODULE_ENVIRONMENT,
        SourceTextModule => &code::SOURCE_TEXT_MODULE,
    }
    without_heads {
        Object => object_kind::<Object>(),
        Array => Kind::of::<Array>(make_array),
        Map => object_kind::<Map>(),
        Set => object_kind::<Set>(),
        MapIterator => object_kind::<MapIterator>(),
        SetIterator => object_kind::<SetIterator>(),
        ArrayIterator => object_kind::<ArrayIterator>(),
        StringIterator => object_kind::<StringIterator>(),
        RegExpStringIterator => object_kind::<RegExpStringIterator>(),
        SymbolObject => object_kind::<SymbolObject>(),
        NumberObject => object_kind::<NumberObject>(),
        BooleanObject => object_kind::<BooleanObject>(),
        BigIntObject => object_kind::<BigIntObject>(),
        Date => object_kind::<Date>(),
        RawJSONObject => object_kind::<RawJSONObject>(),
        RegExpObject => object_kind::<RegExpObject>(),
        Error => object_kind::<Error>(),
        EvalError => object_kind::<EvalError>(),
        InternalError => object_kind::<InternalError>(),
        RangeError => object_kind::<RangeError>(),
        ReferenceError => object_kind::<ReferenceError>(),
        SyntaxError => object_kind::<SyntaxError>(),
        TypeError => object_kind::<TypeError>(),
        URIError => object_kind::<URIError>(),
        AggregateError => object_kind::<AggregateError>(),
        SuppressedError => object_kind::<SuppressedError>(),
        ArrayBuffer => object_kind::<ArrayBuffer>(),
        DataView => object_kind::<DataView>(),
        StringObject => object_kind::<StringObject>(),
        ProxyObject => Kind::of::<ProxyObject>(make_proxy),
        Uint8Array => Kind::of::<Uint8Array>(|loader| make_loaded_typed_array::<Uint8Array>(loader, typed_array::Kind::Uint8Array)),
        Uint8ClampedArray => Kind::of::<Uint8ClampedArray>(|loader| make_loaded_typed_array::<Uint8ClampedArray>(loader, typed_array::Kind::Uint8ClampedArray)),
        Uint16Array => Kind::of::<Uint16Array>(|loader| make_loaded_typed_array::<Uint16Array>(loader, typed_array::Kind::Uint16Array)),
        Uint32Array => Kind::of::<Uint32Array>(|loader| make_loaded_typed_array::<Uint32Array>(loader, typed_array::Kind::Uint32Array)),
        BigUint64Array => Kind::of::<BigUint64Array>(|loader| make_loaded_typed_array::<BigUint64Array>(loader, typed_array::Kind::BigUint64Array)),
        Int8Array => Kind::of::<Int8Array>(|loader| make_loaded_typed_array::<Int8Array>(loader, typed_array::Kind::Int8Array)),
        Int16Array => Kind::of::<Int16Array>(|loader| make_loaded_typed_array::<Int16Array>(loader, typed_array::Kind::Int16Array)),
        Int32Array => Kind::of::<Int32Array>(|loader| make_loaded_typed_array::<Int32Array>(loader, typed_array::Kind::Int32Array)),
        BigInt64Array => Kind::of::<BigInt64Array>(|loader| make_loaded_typed_array::<BigInt64Array>(loader, typed_array::Kind::BigInt64Array)),
        Float16Array => Kind::of::<Float16Array>(|loader| make_loaded_typed_array::<Float16Array>(loader, typed_array::Kind::Float16Array)),
        Float32Array => Kind::of::<Float32Array>(|loader| make_loaded_typed_array::<Float32Array>(loader, typed_array::Kind::Float32Array)),
        Float64Array => Kind::of::<Float64Array>(|loader| make_loaded_typed_array::<Float64Array>(loader, typed_array::Kind::Float64Array)),
        WeakMap => Kind { holds_weakly: true, ..object_kind::<WeakMap>() },
        WeakSet => Kind { holds_weakly: true, ..object_kind::<WeakSet>() },
        WeakRef => Kind { holds_weakly: true, ..object_kind::<WeakRef>() },
        FinalizationRegistry => Kind { holds_weakly: true, ..object_kind::<FinalizationRegistry>() },
        JobCallback => Kind::of::<JobCallback>(make_cell::<JobCallback>),
        BoundFunction => object_kind::<BoundFunction>(),
        EcmascriptFunctionObject => object_kind::<EcmascriptFunctionObject>(),
        EcmascriptFunctionObjectWithRareData => object_kind::<EcmascriptFunctionObjectWithRareData>(),
        ArgumentsObject => object_kind::<ArgumentsObject>(),
        ObjectEnvironment => Kind::of::<ObjectEnvironment>(make_object_environment),
        PrivateEnvironment => Kind::of::<PrivateEnvironment>(make_cell::<PrivateEnvironment>),
        Script => Kind::of::<Script>(make_cell::<Script>),
        ModuleNamespaceObject => object_kind::<ModuleNamespaceObject>(),
        Promise => object_kind::<Promise>(),
        PromiseCapability => Kind::of::<PromiseCapability>(make_cell::<PromiseCapability>),
        ResolvingFunctions => Kind::of::<ResolvingFunctions>(make_cell::<ResolvingFunctions>),
        PromiseResolvingFunction => object_kind::<PromiseResolvingFunction>(),
        PromiseCombinator => Kind::of::<PromiseCombinator>(make_cell::<PromiseCombinator>),
        PromiseResolvingElementFunction => object_kind::<PromiseResolvingElementFunction>(),
        GeneratorObject => object_kind::<GeneratorObject>(),
        IteratorHelper => object_kind::<IteratorHelper>(),
        AsyncGenerator => object_kind::<AsyncGenerator>(),
        AsyncFunctionDriverWrapper => Kind::of::<AsyncFunctionDriverWrapper>(make_cell::<AsyncFunctionDriverWrapper>),
        ObjectPropertyIteratorCacheData => KEYS_OF_FOR_IN_LOOP,
        IteratorRecord => Kind::of::<IteratorRecord>(make_cell::<IteratorRecord>),
        Iterator => object_kind::<Iterator>(),
        ConcatIterator => Kind::of::<ConcatIterator>(make_cell::<ConcatIterator>),
        ZipIterator => Kind::of::<ZipIterator>(make_cell::<ZipIterator>),
        WindowsIterator => Kind::of::<WindowsIterator>(make_cell::<WindowsIterator>),
        FlatMapIterator => Kind::of::<FlatMapIterator>(make_cell::<FlatMapIterator>),
        AsyncFromSyncIterator => object_kind::<AsyncFromSyncIterator>(),
        DisposableResourceStack => Kind::of::<DisposableResourceStack>(make_cell::<DisposableResourceStack>),
        DisposableStack => object_kind::<DisposableStack>(),
        AsyncDisposableStack => object_kind::<AsyncDisposableStack>(),
        Collator => object_kind::<Collator>(),
        CollatorCompareFunction => object_kind::<CollatorCompareFunction>(),
        DateTimeFormat => object_kind::<DateTimeFormat>(),
        DateTimeFormatFunction => object_kind::<DateTimeFormatFunction>(),
        DisplayNames => object_kind::<DisplayNames>(),
        DurationFormat => object_kind::<DurationFormat>(),
        ListFormat => object_kind::<ListFormat>(),
        Locale => object_kind::<Locale>(),
        NumberFormat => object_kind::<NumberFormat>(),
        NumberFormatFunction => object_kind::<NumberFormatFunction>(),
        PluralRules => object_kind::<PluralRules>(),
        RelativeTimeFormat => object_kind::<RelativeTimeFormat>(),
        SegmentIterator => object_kind::<SegmentIterator>(),
        Segmenter => object_kind::<Segmenter>(),
        Segments => object_kind::<Segments>(),
        Duration => object_kind::<Duration>(),
        Instant => object_kind::<Instant>(),
        PlainDate => object_kind::<PlainDate>(),
        PlainDateTime => object_kind::<PlainDateTime>(),
        PlainMonthDay => object_kind::<PlainMonthDay>(),
        PlainTime => object_kind::<PlainTime>(),
        PlainYearMonth => object_kind::<PlainYearMonth>(),
        ZonedDateTime => object_kind::<ZonedDateTime>(),
    }
}

pub fn find_kind(name: &str, embedder: Option<EmbedderWithPage>) -> Option<&'static Kind> {
    let with_heads = kinds_with_heads(embedder).map(|kind| kind.kind);
    let without_heads = CLASSES_WITHOUT_HEADS.iter().filter_map(|&class| kind_of_class(class));
    let of_closures = KINDS_OF_CLOSURES.iter().map(|kind| &kind.kind);
    let of_embedder = embedder.map_or(&[][..], |embedder| embedder.embedder.kinds_without_heads);
    with_heads
        .chain(without_heads)
        .chain(of_closures)
        .chain(of_embedder.iter().copied())
        .find(|kind| kind.name == name)
}

/// A cell of a class that nobody has said anything about. It is no kind that a file can have.
static UNKNOWN: Kind = Kind {
    name: "",
    fields: Vec::new,
    write: |cell, writer| {
        name_module(cell, writer);
        writer.refuse(format!("not supported: {}", class_of(header(cell)).name));
    },
    holds_weakly: false,
    make: |_| Err(Refusal::damaged("it has cells of no kind")),
    read: |_, _| Ok(()),
    after_load: |_, _| Ok(()),
};
