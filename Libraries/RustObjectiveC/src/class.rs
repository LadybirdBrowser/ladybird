/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Classes defined at run time whose methods are Rust closures, for the delegates, observers and outputs that
//! Objective-C APIs call back.
//!
//! - A class is a subclass of `NSObject`, registered once per process by its name. Defining a name again answers the
//!   class that was registered first, as long as its objects own the same type of payload.
//! - Each object owns a payload of type `T`, which [`DefinedClass::new_object`] moves in and `dealloc` drops before it
//!   hands over to `NSObject`'s. Methods are called on whatever thread an API calls them on, and the last reference may
//!   be released on any thread, so `T` is `Send + Sync`.
//! - A method is a block that `imp_implementationWithBlock` makes into an implementation, so its closure lives for as
//!   long as the class, which is the rest of the process. It takes the payload and then the arguments of the method,
//!   which are encoded from their Rust types. On an object that has no payload, as one made with `alloc` and `init`
//!   rather than `new_object` has not, a method does nothing.
//! - A protocol is adopted where the runtime knows it, which it only does once an image that uses it is loaded, so that
//!   `conformsToProtocol:` answers YES. Builds with debug assertions check every method that an adopted protocol
//!   declares against the protocol's encoding of it.

use crate::block::Block;
use crate::encoding::Encode;
use crate::runtime::{Class, Id, ObjcBool, RawId, Sel, ThreadSafeId, send_to_superclass};
use crate::sel;
use crate::signature::{EncodingBuffer, Signature};
use std::any::TypeId;
use std::ffi::{CStr, CString, c_char, c_void};
use std::marker::PhantomData;
use std::ptr::NonNull;
use std::sync::{Mutex, PoisonError};

// `struct objc_method_description` of <objc/runtime.h>.
#[repr(C)]
struct MethodDescription {
    name: Sel,
    types: *const c_char,
}

#[link(name = "objc", kind = "dylib")]
unsafe extern "C" {
    fn objc_allocateClassPair(superclass: *mut c_void, name: *const c_char, extra_bytes: usize) -> *mut c_void;
    fn objc_registerClassPair(class: *mut c_void);
    fn objc_disposeClassPair(class: *mut c_void);
    fn objc_getProtocol(name: *const c_char) -> *mut c_void;
    fn class_addIvar(
        class: *mut c_void,
        name: *const c_char,
        size: usize,
        alignment: u8,
        types: *const c_char,
    ) -> ObjcBool;
    fn class_getInstanceVariable(class: *mut c_void, name: *const c_char) -> *mut c_void;
    fn ivar_getOffset(ivar: *mut c_void) -> isize;
    fn class_addMethod(
        class: *mut c_void,
        selector: Sel,
        implementation: *const c_void,
        types: *const c_char,
    ) -> ObjcBool;
    fn class_addProtocol(class: *mut c_void, protocol: *mut c_void) -> ObjcBool;
    fn class_getSuperclass(class: *mut c_void) -> *mut c_void;
    fn object_getClass(object: *mut c_void) -> *mut c_void;
    fn protocol_getMethodDescription(
        protocol: *mut c_void,
        selector: Sel,
        is_required_method: ObjcBool,
        is_instance_method: ObjcBool,
    ) -> MethodDescription;
    fn imp_implementationWithBlock(block: *mut c_void) -> *const c_void;
    fn imp_removeBlock(implementation: *const c_void) -> ObjcBool;
}

/// The instance variable that holds the pointer to an object's payload, which is null until the payload is moved in
/// and once it is dropped.
const PAYLOAD_VARIABLE_NAME: &CStr = c"ladybirdRustPayload";

/// The classes that this process defined, with the type of payload their objects own and where they hold it.
struct DefinedClassRecord {
    name: CString,
    class: Class,
    payload_type: TypeId,
    payload_offset: isize,
}

static DEFINED_CLASSES: Mutex<Vec<DefinedClassRecord>> = Mutex::new(Vec::new());

/// A subclass of `NSObject` to register, whose objects own a payload of type `T`.
pub struct ClassDefinition<T> {
    name: CString,
    protocols: Vec<CString>,
    methods: Vec<MethodDefinition>,
    payload: PhantomData<fn(T) -> T>,
}

struct MethodDefinition {
    selector: Sel,
    encoding: &'static EncodingBuffer,
    implementation_for_payload_at: Box<dyn FnOnce(isize) -> *const c_void>,
}

impl<T: Send + Sync + 'static> ClassDefinition<T> {
    pub fn new(name: &CStr) -> Self {
        Self {
            name: name.to_owned(),
            protocols: Vec::new(),
            methods: Vec::new(),
            payload: PhantomData,
        }
    }

    /// Adopts the protocol of the name, where the runtime knows it once the class is registered.
    pub fn conforming_to(mut self, protocol: &CStr) -> Self {
        self.protocols.push(protocol.to_owned());
        self
    }

    /// Adds a method that runs the closure with the payload of the object and the arguments of `S`, and returns
    /// nothing.
    pub fn with_method<S: Signature, F: MethodFunction<T, S>>(mut self, selector: Sel, implementation: F) -> Self {
        self.methods.push(MethodDefinition {
            selector,
            encoding: S::METHOD_ENCODING,
            implementation_for_payload_at: Box::new(move |payload_offset| {
                implementation.into_implementation(payload_offset)
            }),
        });
        self
    }

    /// The methods that an adopted protocol the runtime knows declares with other types than they are defined with
    /// here, each described with both encodings. Empty when every method is passed what its protocol declares.
    pub fn disagreements_with_protocols(&self) -> Vec<String> {
        let known_protocols: Vec<(&CString, *mut c_void)> = self
            .protocols
            .iter()
            .filter_map(|name| {
                // SAFETY: The name is a C string.
                let protocol = unsafe { objc_getProtocol(name.as_ptr()) };
                (!protocol.is_null()).then_some((name, protocol))
            })
            .collect();
        let mut disagreements = Vec::new();
        for method in &self.methods {
            for (protocol_name, protocol) in &known_protocols {
                let Some(declared) = declared_encoding(*protocol, method.selector) else {
                    continue;
                };
                let defined = method.encoding.as_c_str();
                if !encodings_agree(declared.to_bytes(), defined.to_bytes()) {
                    disagreements.push(format!(
                        "{} is {} in {} but {} in {}",
                        method.selector.name().to_string_lossy(),
                        declared.to_string_lossy(),
                        protocol_name.to_string_lossy(),
                        defined.to_string_lossy(),
                        self.name.to_string_lossy(),
                    ));
                }
            }
        }
        disagreements
    }

    /// Registers the class, or answers the class of the name that was registered before. None where the name is taken
    /// by a class that this did not define, or by one whose objects own another type of payload, or where the runtime
    /// refused the class.
    pub fn register(self) -> Option<DefinedClass<T>> {
        if cfg!(debug_assertions) {
            let disagreements = self.disagreements_with_protocols();
            assert!(disagreements.is_empty(), "{}", disagreements.join("\n"));
        }

        let mut defined_classes = DEFINED_CLASSES.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(record) = defined_classes.iter().find(|record| record.name == self.name) {
            return (record.payload_type == TypeId::of::<T>()).then_some(DefinedClass {
                class: record.class,
                payload_offset: record.payload_offset,
                payload: PhantomData,
            });
        }
        if Class::named(&self.name).is_some() {
            return None;
        }

        let superclass = Class::named(c"NSObject")?;
        // SAFETY: NSObject can be subclassed, and the runtime copies the name.
        let class = NonNull::new(unsafe { objc_allocateClassPair(superclass.as_ptr(), self.name.as_ptr(), 0) })?;
        let class = Class::from_allocated(class);
        let Some(payload_offset) = add_payload_variable(class) else {
            // SAFETY: The class was allocated by this and not registered.
            unsafe { objc_disposeClassPair(class.as_ptr()) };
            return None;
        };

        for name in &self.protocols {
            // SAFETY: The name is a C string.
            let protocol = unsafe { objc_getProtocol(name.as_ptr()) };
            if !protocol.is_null() {
                // SAFETY: The class is not registered yet, and the protocol is one the runtime knows.
                unsafe { class_addProtocol(class.as_ptr(), protocol) };
            }
        }

        let mut implementations = Vec::with_capacity(self.methods.len() + 1);
        let mut methods_were_added = true;
        for method in self.methods {
            let implementation = (method.implementation_for_payload_at)(payload_offset);
            implementations.push(implementation);
            methods_were_added = add_method(class, method.selector, implementation, method.encoding);
            if !methods_were_added {
                break;
            }
        }
        if methods_were_added {
            let implementation = dealloc_implementation::<T>(payload_offset, superclass);
            implementations.push(implementation);
            methods_were_added = add_method(class, sel!("dealloc"), implementation, <fn()>::METHOD_ENCODING);
        }
        if !methods_were_added {
            for implementation in implementations {
                // SAFETY: Each implementation was made from a block, which this releases as no class uses it.
                unsafe { imp_removeBlock(implementation) };
            }
            // SAFETY: The class was allocated by this and not registered.
            unsafe { objc_disposeClassPair(class.as_ptr()) };
            return None;
        }

        // SAFETY: The class was allocated by this, and has its instance variable and methods.
        unsafe { objc_registerClassPair(class.as_ptr()) };
        defined_classes.push(DefinedClassRecord {
            name: self.name,
            class,
            payload_type: TypeId::of::<T>(),
            payload_offset,
        });
        Some(DefinedClass {
            class,
            payload_offset,
            payload: PhantomData,
        })
    }
}

/// Adds the instance variable of the payload to a class that is not registered yet, and answers its offset in each
/// object.
fn add_payload_variable(class: Class) -> Option<isize> {
    let size = size_of::<*mut c_void>();
    let alignment = u8::try_from(align_of::<*mut c_void>().trailing_zeros()).ok()?;
    // SAFETY: The class is not registered yet, and the variable is a pointer, encoded as such.
    let added = unsafe {
        class_addIvar(
            class.as_ptr(),
            PAYLOAD_VARIABLE_NAME.as_ptr(),
            size,
            alignment,
            c"^v".as_ptr(),
        )
    };
    if added == 0 {
        return None;
    }
    // SAFETY: The class has the variable.
    let variable = unsafe { class_getInstanceVariable(class.as_ptr(), PAYLOAD_VARIABLE_NAME.as_ptr()) };
    // SAFETY: The variable is one of the class's.
    (!variable.is_null()).then(|| unsafe { ivar_getOffset(variable) })
}

/// Adds a method to a class that is not registered yet, which fails where the class has a method of the selector.
fn add_method(class: Class, selector: Sel, implementation: *const c_void, encoding: &'static EncodingBuffer) -> bool {
    // SAFETY: The class is not registered yet, and the implementation takes and returns what the encoding describes.
    unsafe { class_addMethod(class.as_ptr(), selector, implementation, encoding.as_c_str().as_ptr()) != 0 }
}

/// The encoding with which a protocol the runtime knows declares an instance method, where it does.
fn declared_encoding(protocol: *mut c_void, selector: Sel) -> Option<&'static CStr> {
    [1, 0].into_iter().find_map(|is_required_method| {
        // SAFETY: The protocol is one the runtime knows.
        let description = unsafe { protocol_getMethodDescription(protocol, selector, is_required_method, 1) };
        // SAFETY: The runtime keeps a protocol, and the encodings of its methods, for as long as the process lives.
        (!description.types.is_null()).then(|| unsafe { CStr::from_ptr(description.types) })
    })
}

/// The payload of a live object of a defined class, or of a subclass of it, where it has one.
///
/// # Safety
///
/// The object must be live, and an object of a class defined with a payload of type `T` at the offset, or of a
/// subclass of one. The payload must not be used once the object is deallocated.
unsafe fn payload_at<'a, T>(object: *mut c_void, payload_offset: isize) -> Option<&'a T> {
    // SAFETY: The caller vouches that the object holds the pointer to its payload at the offset.
    let payload = unsafe { object.cast::<u8>().offset(payload_offset).cast::<*const T>().read() };
    // SAFETY: A payload lives until the object is deallocated.
    unsafe { payload.as_ref() }
}

/// The `dealloc` of a defined class, which drops the payload and then deallocates the object as `NSObject` does.
fn dealloc_implementation<T: Send + Sync + 'static>(payload_offset: isize, superclass: Class) -> *const c_void {
    let dealloc = Block::<fn(RawId)>::new(move |object: RawId| {
        // SAFETY: The runtime sends `dealloc` once, when the last reference to the object is released, so nothing else
        // uses the payload, whose pointer is at the offset.
        unsafe {
            let slot = object.as_ptr().cast::<u8>().offset(payload_offset).cast::<*mut T>();
            let payload = slot.replace(std::ptr::null_mut());
            if !payload.is_null() {
                drop(Box::from_raw(payload));
            }
        }
        // SAFETY: Every `dealloc` ends with that of its superclass, which takes nothing.
        unsafe { send_to_superclass(object.as_ptr(), superclass, sel!("dealloc"), ()) };
    });
    // SAFETY: The block takes the receiver and returns nothing, as `dealloc` does.
    unsafe { imp_implementationWithBlock(dealloc.as_ptr()) }
}

/// A class that [`ClassDefinition::register`] registered, whose objects own a payload of type `T`.
pub struct DefinedClass<T> {
    class: Class,
    payload_offset: isize,
    payload: PhantomData<fn(T) -> T>,
}

impl<T> Clone for DefinedClass<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for DefinedClass<T> {}

impl<T: Send + Sync + 'static> DefinedClass<T> {
    pub fn class(self) -> Class {
        self.class
    }

    /// A new object of the class that owns the payload. Its methods only use the payload, so it may be used and
    /// released on any thread.
    pub fn new_object(self, payload: T) -> ThreadSafeId {
        let object = self.class.new_object();
        let payload = Box::into_raw(Box::new(payload));
        // SAFETY: The object is a new object of the class, whose payload pointer is at the offset and still null.
        unsafe {
            object
                .as_ptr()
                .cast::<u8>()
                .offset(self.payload_offset)
                .cast::<*mut T>()
                .write(payload);
        }
        // SAFETY: The class adds methods to NSObject's that use nothing but the payload, which is `Send + Sync`.
        unsafe { ThreadSafeId::new(object) }
    }

    /// The payload of an object, where it is an object of this class.
    pub fn payload_of(self, object: &Id) -> Option<&T> {
        if !self.is_class_of(object) {
            return None;
        }
        // SAFETY: The object is live while it is borrowed, and is an object of this class.
        unsafe { payload_at(object.as_ptr(), self.payload_offset) }
    }

    fn is_class_of(self, object: &Id) -> bool {
        // SAFETY: The object is live.
        let mut class = unsafe { object_getClass(object.as_ptr()) };
        while !class.is_null() {
            if class == self.class.as_ptr() {
                return true;
            }
            // SAFETY: The runtime keeps every class.
            class = unsafe { class_getSuperclass(class) };
        }
        false
    }
}

mod sealed {
    pub trait Method<T, S> {}
}

/// A closure that implements a method of a defined class: `Fn` of a reference to the payload and the arguments of
/// `S`, and `Send + Sync + 'static`.
pub trait MethodFunction<T, S: Signature>: sealed::Method<T, S> + Send + Sync + Sized + 'static {
    /// The implementation of the method for objects whose payload pointer is at the offset.
    #[doc(hidden)]
    fn into_implementation(self, payload_offset: isize) -> *const c_void;
}

macro_rules! method_functions {
    ($($argument:ident: $type:ident),*) => {
        impl<T, Function, $($type: Encode),*> sealed::Method<T, fn($($type),*)> for Function
        where
            T: Send + Sync + 'static,
            Function: Fn(&T $(, $type)*) + Send + Sync + 'static
        {
        }

        impl<T, Function, $($type: Encode),*> MethodFunction<T, fn($($type),*)> for Function
        where
            T: Send + Sync + 'static,
            Function: Fn(&T $(, $type)*) + Send + Sync + 'static
        {
            fn into_implementation(self, payload_offset: isize) -> *const c_void {
                let method = self;
                let block = Block::<fn(RawId $(, $type)*)>::new(move |object: RawId $(, $argument: $type)*| {
                    // SAFETY: The runtime calls a method on a live object of the class, whose payload is at the
                    // offset, and the payload is used only for the call.
                    if let Some(payload) = unsafe { payload_at::<T>(object.as_ptr(), payload_offset) } {
                        method(payload $(, $argument)*);
                    }
                });
                // SAFETY: The block takes the receiver and then the arguments of the method, and returns nothing as
                // the method does.
                unsafe { imp_implementationWithBlock(block.as_ptr()) }
            }
        }
    };
}

method_functions!();
method_functions!(a: A);
method_functions!(a: A, b: B);
method_functions!(a: A, b: B, c: C);
method_functions!(a: A, b: B, c: C, d: D);
method_functions!(a: A, b: B, c: C, d: D, e: E);

/// What the C calling convention passes for one type of an encoding, which is what two encodings of a method have to
/// agree on: an object of any class, a pointer to anything, and a struct by its name.
#[derive(Debug, PartialEq, Eq)]
enum Passed<'a> {
    Object,
    Block,
    Class,
    Selector,
    Pointer,
    Aggregate(&'a [u8]),
    Scalar(u8),
}

/// Whether two encodings describe functions that are passed the same arguments and return the same.
fn encodings_agree(first: &[u8], second: &[u8]) -> bool {
    matches!((passed_types(first), passed_types(second)), (Some(first), Some(second)) if first == second)
}

/// The types of an encoding, without their qualifiers and offsets, or None where it does not parse.
fn passed_types(mut encoding: &[u8]) -> Option<Vec<Passed<'_>>> {
    let mut types = Vec::new();
    while !encoding.is_empty() {
        types.push(next_type(&mut encoding)?);
        while let [b'0'..=b'9' | b'-', rest @ ..] = encoding {
            encoding = rest;
        }
    }
    Some(types)
}

fn next_type<'a>(encoding: &mut &'a [u8]) -> Option<Passed<'a>> {
    while let [b'r' | b'n' | b'N' | b'o' | b'O' | b'R' | b'V' | b'A' | b'j', rest @ ..] = *encoding {
        *encoding = rest;
    }
    let (&first, rest) = encoding.split_first()?;
    *encoding = rest;
    Some(match first {
        b'@' => match *encoding {
            [b'?', b'<', rest @ ..] => {
                *encoding = rest;
                skip_enclosed(encoding)?;
                Passed::Block
            }
            [b'?', rest @ ..] => {
                *encoding = rest;
                Passed::Block
            }
            [b'"', rest @ ..] => {
                *encoding = rest;
                skip_quoted(encoding)?;
                Passed::Object
            }
            _ => Passed::Object,
        },
        b'#' => Passed::Class,
        b':' => Passed::Selector,
        b'*' => Passed::Pointer,
        b'^' => {
            next_type(encoding)?;
            Passed::Pointer
        }
        b'{' | b'(' | b'[' => {
            let name_length = encoding
                .iter()
                .position(|byte| matches!(byte, b'=' | b'}' | b')' | b']'))?;
            let name = &encoding[..name_length];
            skip_enclosed(encoding)?;
            Passed::Aggregate(name)
        }
        scalar => Passed::Scalar(scalar),
    })
}

/// Skips what is enclosed by the bracket that was just read, up to and including the bracket that closes it.
fn skip_enclosed(encoding: &mut &[u8]) -> Option<()> {
    let mut depth = 1;
    while depth > 0 {
        let (&first, rest) = encoding.split_first()?;
        *encoding = rest;
        match first {
            b'{' | b'(' | b'[' | b'<' => depth += 1,
            b'}' | b')' | b']' | b'>' => depth -= 1,
            b'"' => skip_quoted(encoding)?,
            _ => {}
        }
    }
    Some(())
}

/// Skips a name that is quoted, up to and including the quote that ends it.
fn skip_quoted(encoding: &mut &[u8]) -> Option<()> {
    let length = encoding.iter().position(|&byte| byte == b'"')?;
    *encoding = &encoding[length + 1..];
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{AutoreleasePool, send};
    use crate::test_support::{DropCount, DropToken, foundation_class, string};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread::ThreadId;

    struct Evictions {
        evicted: Mutex<Vec<(usize, usize)>>,
        _token: DropToken,
    }

    fn eviction_observer(name: &CStr, drops: &DropCount) -> (DefinedClass<Evictions>, ThreadSafeId) {
        let class = ClassDefinition::<Evictions>::new(name)
            .conforming_to(c"NSCacheDelegate")
            .with_method(
                sel!("cache:willEvictObject:"),
                |evictions: &Evictions, cache: RawId, object: RawId| {
                    evictions
                        .evicted
                        .lock()
                        .unwrap()
                        .push((cache.as_ptr().addr(), object.as_ptr().addr()));
                },
            )
            .register()
            .expect("a defined class");
        let object = class.new_object(Evictions {
            evicted: Mutex::new(Vec::new()),
            _token: drops.token(),
        });
        (class, object)
    }

    fn protocol(name: &CStr) -> *mut c_void {
        // SAFETY: The name is a C string.
        let protocol = unsafe { objc_getProtocol(name.as_ptr()) };
        assert!(!protocol.is_null(), "the runtime knows {name:?}");
        protocol
    }

    #[test]
    fn foundation_calls_a_method_of_a_protocol_that_the_class_conforms_to() {
        let drops = DropCount::default();
        let pool = AutoreleasePool::push();
        let (class, observer) = eviction_observer(c"LadybirdObjcTestEvictionObserver", &drops);
        // SAFETY: `-conformsToProtocol:` takes a protocol and answers a BOOL.
        let conforms: ObjcBool = unsafe {
            send(
                observer.as_ptr(),
                sel!("conformsToProtocol:"),
                (protocol(c"NSCacheDelegate"),),
            )
        };
        assert_eq!(conforms, 1);
        assert!(observer.responds_to(sel!("cache:willEvictObject:")));
        assert!(!observer.responds_to(sel!("cacheDidSomethingElse:")));

        let cache = foundation_class(c"NSCache").new_object();
        let key = string(c"key");
        let value = string(c"value");
        // SAFETY: NSCache takes a delegate, which it does not retain, and objects and keys to cache.
        unsafe {
            send::<_, ()>(cache.as_ptr(), sel!("setDelegate:"), (observer.as_ptr(),));
            send::<_, ()>(
                cache.as_ptr(),
                sel!("setObject:forKey:"),
                (value.as_ptr(), key.as_ptr()),
            );
            send::<_, ()>(cache.as_ptr(), sel!("removeObjectForKey:"), (key.as_ptr(),));
        }
        let evictions = class.payload_of(&observer).expect("the payload of the observer");
        assert_eq!(
            *evictions.evicted.lock().unwrap(),
            [(cache.as_ptr().addr(), value.as_ptr().addr())]
        );

        drop(cache);
        drop(pool);
        assert_eq!(drops.count(), 0);
        drop(observer);
        assert_eq!(drops.count(), 1, "dealloc drops the payload");
    }

    struct Notifications {
        threads: Mutex<Vec<ThreadId>>,
    }

    #[test]
    fn method_called_on_another_thread_reaches_the_payload() {
        let pool = AutoreleasePool::push();
        let class = ClassDefinition::<Notifications>::new(c"LadybirdObjcTestNotificationObserver")
            .with_method(
                sel!("observeNotification:"),
                |notifications: &Notifications, _notification: RawId| {
                    notifications.threads.lock().unwrap().push(std::thread::current().id());
                },
            )
            .register()
            .expect("a defined class");
        let observer = class.new_object(Notifications {
            threads: Mutex::new(Vec::new()),
        });
        // SAFETY: `+defaultCenter` takes nothing.
        let center: *mut c_void = unsafe {
            send(
                foundation_class(c"NSNotificationCenter").as_ptr(),
                sel!("defaultCenter"),
                (),
            )
        };
        let name = string(c"LadybirdObjcTestNotification");
        // SAFETY: `-addObserver:selector:name:object:` takes the observer, the selector of a method that takes the
        // notification, its name, and an object to observe, which can be nil.
        unsafe {
            send::<_, ()>(
                center,
                sel!("addObserver:selector:name:object:"),
                (
                    observer.as_ptr(),
                    sel!("observeNotification:"),
                    name.as_ptr(),
                    std::ptr::null_mut::<c_void>(),
                ),
            );
        }

        let observer_on_thread = observer.clone();
        let posting_thread = std::thread::spawn(move || {
            let _pool = AutoreleasePool::push();
            let name = string(c"LadybirdObjcTestNotification");
            // SAFETY: The default center may be used from any thread, and `-postNotificationName:object:` takes a
            // name and an object, which can be nil.
            unsafe {
                let center: *mut c_void = send(
                    foundation_class(c"NSNotificationCenter").as_ptr(),
                    sel!("defaultCenter"),
                    (),
                );
                send::<_, ()>(
                    center,
                    sel!("postNotificationName:object:"),
                    (name.as_ptr(), std::ptr::null_mut::<c_void>()),
                );
            }
            let notifications = class
                .payload_of(&observer_on_thread)
                .expect("the payload of the observer");
            (
                std::thread::current().id(),
                notifications.threads.lock().unwrap().clone(),
            )
        });
        let (posting_thread_id, threads_seen_on_posting_thread) =
            posting_thread.join().expect("the posting thread finishes");
        assert_ne!(posting_thread_id, std::thread::current().id());
        assert_eq!(threads_seen_on_posting_thread, [posting_thread_id]);

        // SAFETY: `-removeObserver:` takes the observer.
        unsafe { send::<_, ()>(center, sel!("removeObserver:"), (observer.as_ptr(),)) };
        drop(pool);
    }

    #[test]
    fn payload_is_dropped_once_when_the_last_reference_is_released() {
        let drops = DropCount::default();
        let class = ClassDefinition::<DropToken>::new(c"LadybirdObjcTestPayloadOwner")
            .register()
            .expect("a defined class");
        let object = class.new_object(drops.token());
        let copies: Vec<ThreadSafeId> = (0..4).map(|_| object.clone()).collect();
        drop(object);
        assert_eq!(drops.count(), 0);
        std::thread::spawn(move || drop(copies))
            .join()
            .expect("the thread finishes");
        assert_eq!(drops.count(), 1);
    }

    #[test]
    fn registering_a_class_again_answers_the_class_registered_first() {
        let calls = std::sync::Arc::new(AtomicUsize::new(0));
        let define = {
            let calls = calls.clone();
            move || {
                let calls = calls.clone();
                ClassDefinition::<usize>::new(c"LadybirdObjcTestRegisteredTwice")
                    .with_method(sel!("countCall"), move |_: &usize| {
                        calls.fetch_add(1, Ordering::Relaxed);
                    })
                    .register()
            }
        };
        let threads: Vec<_> = (0..4).map(|_| std::thread::spawn(define.clone())).collect();
        let classes: Vec<Class> = threads
            .into_iter()
            .map(|thread| {
                thread
                    .join()
                    .expect("the thread finishes")
                    .expect("a defined class")
                    .class()
            })
            .collect();
        assert!(classes.iter().all(|&class| class == classes[0]));
        assert_eq!(define().expect("a defined class").class(), classes[0]);
        assert_eq!(Class::named(c"LadybirdObjcTestRegisteredTwice"), Some(classes[0]));

        let object = define().expect("a defined class").new_object(7);
        // SAFETY: The class answers `countCall` with a method that takes nothing.
        unsafe { send::<_, ()>(object.as_ptr(), sel!("countCall"), ()) };
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        assert!(
            ClassDefinition::<u32>::new(c"LadybirdObjcTestRegisteredTwice")
                .register()
                .is_none(),
            "a defined class keeps the type of its payload"
        );
        assert!(
            ClassDefinition::<u32>::new(c"NSObject").register().is_none(),
            "a class of the system keeps its name"
        );
    }

    #[test]
    fn protocol_that_the_runtime_does_not_know_is_left_out() {
        let class = ClassDefinition::<()>::new(c"LadybirdObjcTestUnknownProtocolAdopter")
            .conforming_to(c"LadybirdObjcTestProtocolThatNoImageDeclares")
            .with_method(sel!("doNothing"), |_: &()| {})
            .register()
            .expect("a defined class");
        let object = class.new_object(());
        assert!(object.responds_to(sel!("doNothing")));
    }

    fn definition_with_wrong_encoding() -> ClassDefinition<()> {
        ClassDefinition::<()>::new(c"LadybirdObjcTestWrongEncoding")
            .conforming_to(c"NSCacheDelegate")
            .with_method(sel!("cache:willEvictObject:"), |_: &(), _cache: RawId, _object: u32| {})
            .with_method(sel!("notInTheProtocol:"), |_: &(), _value: u32| {})
    }

    #[test]
    fn method_that_disagrees_with_its_protocol_is_found() {
        let disagreements = definition_with_wrong_encoding().disagreements_with_protocols();
        assert_eq!(
            disagreements,
            [
                "cache:willEvictObject: is v32@0:8@16@24 in NSCacheDelegate but v28@0:8@16I24 in LadybirdObjcTestWrongEncoding"
            ]
        );
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "cache:willEvictObject: is v32@0:8@16@24 in NSCacheDelegate")]
    fn registering_a_method_that_disagrees_with_its_protocol_panics() {
        let _ = definition_with_wrong_encoding().register();
    }

    #[test]
    fn encodings_agree_on_what_is_passed() {
        assert!(encodings_agree(
            b"v40@0:8@16^{opaqueCMSampleBuffer=}24q32",
            b"v40@0:8@16^v24q32"
        ));
        assert!(encodings_agree(b"v32@0:8@\"NSCache\"16@24", b"v32@0:8@16@24"));
        assert!(encodings_agree(b"v24@0:8r*16", b"v24@0:8^v16"));
        assert!(encodings_agree(
            b"v48@0:8{CGRect={CGPoint=dd}{CGSize=dd}}16",
            b"v48@0:8{CGRect=\"origin\"{CGPoint=\"x\"d\"y\"d}\"size\"{CGSize=dd}}16"
        ));
        assert!(encodings_agree(b"v24@0:8@?<v@?@\"NSError\">16", b"v24@0:8@?16"));
        assert!(!encodings_agree(b"v32@0:8@16@24", b"v28@0:8@16I24"));
        assert!(!encodings_agree(b"v32@0:8@16@24", b"v24@0:8@16"));
        assert!(!encodings_agree(b"v32@0:8@16@24", b"v32@0:8@16^v24"));
        assert!(!encodings_agree(b"B24@0:8@16", b"v24@0:8@16"));
        assert!(!encodings_agree(b"v24@0:8{CGPoint=dd}16", b"v24@0:8{CGSize=dd}16"));
        assert!(!encodings_agree(b"v24@0:8{CGPoint=dd", b"v24@0:8{CGPoint=dd}16"));
    }
}
