/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The parts of the Objective-C runtime that everything else is driven through: classes and selectors by name,
//! messages sent through `objc_msgSend`, and the reference counts of objects.
//!
//! `objc_msgSend` is called through a function pointer of the exact type of each message, as the compiler would call
//! it. Three rules keep that sound on every Mac:
//! - A struct is answered as the C calling convention returns it. On Intel, a struct too large for registers is
//!   written to memory that the caller passes ahead of the receiver, which only `objc_msgSend_stret` expects, so
//!   [`send`] picks that messenger by the size of what it answers. Apple silicon passes that memory in a register of
//!   its own, so there `objc_msgSend` answers every struct.
//! - Nothing newer than the deployment target is linked by name. A method is asked about with `respondsToSelector:`
//!   and a constant is looked up with `dlsym` first, so that the process still starts on an older system.
//! - No message throws. Nothing here catches an Objective-C exception, and one that unwound through these frames would
//!   skip their destructors, so a message is only sent with arguments that its method accepts.
//!
//! An [`Id`] stays on the thread that made it, as most classes are not safe to use from any thread. A
//! [`ThreadSafeId`] is one whose maker vouched that the class of its object is.

use crate::encoding::Encode;
use std::ffi::{CStr, c_char, c_void};
use std::ops::Deref;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicPtr, Ordering};

/// A selector, which the runtime keeps for as long as the process lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct Sel(*const c_void);

/// A class, which the runtime keeps for as long as the process lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct Class(NonNull<c_void>);

// SAFETY: Selectors and classes are never freed, and the runtime's functions on them may be called on any thread.
unsafe impl Send for Sel {}
// SAFETY: As above.
unsafe impl Sync for Sel {}
// SAFETY: As above.
unsafe impl Send for Class {}
// SAFETY: As above.
unsafe impl Sync for Class {}

/// The `BOOL` of a message, which is a `signed char` on Intel and a `bool` on Apple silicon. Either is passed and
/// returned as one byte that is 0 or 1.
pub type ObjcBool = i8;

#[link(name = "objc", kind = "dylib")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn sel_getName(selector: Sel) -> *const c_char;
    fn class_getProperty(class: *mut c_void, name: *const c_char) -> *mut c_void;
    fn class_getClassMethod(class: *mut c_void, selector: Sel) -> *mut c_void;
    fn objc_msgSend();
    #[cfg(target_arch = "x86_64")]
    fn objc_msgSend_stret();
    fn objc_msgSendSuper();
    fn objc_retain(object: *mut c_void) -> *mut c_void;
    fn objc_release(object: *mut c_void);
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

// `RTLD_DEFAULT` of <dlfcn.h> on macOS.
const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;

/// The address of a symbol of any image loaded into the process, or null where none has it.
pub fn address_of_symbol(name: &CStr) -> *mut c_void {
    // SAFETY: The name is a C string.
    unsafe { dlsym(RTLD_DEFAULT, name.as_ptr()) }
}

/// The selector named `name`, which ends in a nul, cached in `cache`. `sel!` calls this.
#[doc(hidden)]
pub fn cached_selector(cache: &AtomicPtr<c_void>, name: &'static str) -> Sel {
    let cached = cache.load(Ordering::Relaxed);
    if !cached.is_null() {
        return Sel(cached);
    }
    let name = CStr::from_bytes_with_nul(name.as_bytes()).expect("a selector name ends in a nul");
    // SAFETY: The name is a C string.
    let selector = unsafe { sel_registerName(name.as_ptr()) };
    cache.store(selector.0.cast_mut(), Ordering::Relaxed);
    selector
}

/// The selector of a literal name, looked up once.
#[macro_export]
macro_rules! sel {
    ($name:literal) => {{
        static CACHE: ::std::sync::atomic::AtomicPtr<::std::ffi::c_void> =
            ::std::sync::atomic::AtomicPtr::new(::std::ptr::null_mut());
        $crate::cached_selector(&CACHE, ::std::concat!($name, "\0"))
    }};
}

impl Sel {
    pub fn name(self) -> &'static CStr {
        // SAFETY: The runtime keeps the name of a selector for as long as the selector.
        unsafe { CStr::from_ptr(sel_getName(self)) }
    }
}

impl Class {
    /// The class of the name, where the runtime has one.
    pub fn named(name: &CStr) -> Option<Class> {
        // SAFETY: The name is a C string.
        NonNull::new(unsafe { objc_getClass(name.as_ptr()) }).map(Class)
    }

    /// A class that `objc_allocateClassPair` made, which is used as one only while the runtime keeps it.
    pub(crate) fn from_allocated(class: NonNull<c_void>) -> Class {
        Class(class)
    }

    pub fn as_ptr(self) -> *mut c_void {
        self.0.as_ptr()
    }

    pub fn has_property(self, name: &CStr) -> bool {
        // SAFETY: The class is live, and the name is a C string.
        !unsafe { class_getProperty(self.as_ptr(), name.as_ptr()) }.is_null()
    }

    pub fn responds_to_class_message(self, selector: Sel) -> bool {
        // SAFETY: The class is live.
        !unsafe { class_getClassMethod(self.as_ptr(), selector) }.is_null()
    }

    pub fn is_subclass_of(self, other: Class) -> bool {
        // SAFETY: Both classes are live, and the message takes a class and answers a BOOL.
        unsafe { send::<_, ObjcBool>(self.as_ptr(), sel!("isSubclassOfClass:"), (other.as_ptr(),)) != 0 }
    }

    /// A new object of the class, made with `alloc` and `init`.
    pub fn new_object(self) -> Id {
        // SAFETY: `alloc` and `init` answer a new object that the caller owns.
        unsafe {
            let allocated: *mut c_void = send(self.as_ptr(), sel!("alloc"), ());
            let initialized: *mut c_void = send(allocated, sel!("init"), ());
            Id::adopt(initialized).expect("a new object")
        }
    }
}

/// Arguments of a message, which are passed to `objc_msgSend` as the C function of the message's type takes them.
///
/// # Safety
///
/// Each argument must be of a type that the C calling convention passes as the Objective-C method declares it.
pub unsafe trait MessageArguments {
    /// Calls the messenger as the C function of the message's type.
    ///
    /// # Safety
    ///
    /// The receiver must answer the selector with a method that takes these arguments and returns `R` as the
    /// messenger does.
    #[doc(hidden)]
    unsafe fn send_through<R>(
        messenger: unsafe extern "C" fn(),
        receiver: *mut c_void,
        selector: Sel,
        arguments: Self,
    ) -> R;
}

macro_rules! message_arguments {
    ($($argument:ident: $type:ident),*) => {
        // SAFETY: The arguments are passed as the C function type of the message passes them.
        unsafe impl<$($type),*> MessageArguments for ($($type,)*) {
            unsafe fn send_through<R>(
                messenger: unsafe extern "C" fn(),
                receiver: *mut c_void,
                selector: Sel,
                ($($argument,)*): Self,
            ) -> R {
                // SAFETY: The messenger jumps to the method, which the caller vouches takes these arguments and
                // returns `R` as the messenger does.
                let function = unsafe {
                    std::mem::transmute::<unsafe extern "C" fn(), unsafe extern "C" fn(*mut c_void, Sel $(, $type)*) -> R>(
                        messenger,
                    )
                };
                // SAFETY: As above.
                unsafe { function(receiver, selector $(, $argument)*) }
            }
        }
    };
}

message_arguments!();
message_arguments!(a: A);
message_arguments!(a: A, b: B);
message_arguments!(a: A, b: B, c: C);
message_arguments!(a: A, b: B, c: C, d: D);
message_arguments!(a: A, b: B, c: C, d: D, e: E);
message_arguments!(a: A, b: B, c: C, d: D, e: E, f: F);
message_arguments!(a: A, b: B, c: C, d: D, e: E, f: F, g: G);
message_arguments!(a: A, b: B, c: C, d: D, e: E, f: F, g: G, h: H);

/// The messenger that answers a value of the size as the C calling convention returns it. Intel returns a value in up
/// to two registers, and only a struct is larger.
#[cfg(target_arch = "x86_64")]
fn messenger_answering(size_of_answer: usize) -> unsafe extern "C" fn() {
    if size_of_answer > 2 * size_of::<usize>() {
        objc_msgSend_stret
    } else {
        objc_msgSend
    }
}

/// The messenger that answers a value of the size as the C calling convention returns it, which is `objc_msgSend` for
/// every size on Apple silicon.
#[cfg(not(target_arch = "x86_64"))]
fn messenger_answering(_size_of_answer: usize) -> unsafe extern "C" fn() {
    objc_msgSend
}

/// Sends the message to the receiver.
///
/// # Safety
///
/// The receiver must be a live object or class that answers the selector with a method that takes these arguments and
/// returns `R`.
pub unsafe fn send<A: MessageArguments, R: Encode>(receiver: *mut c_void, selector: Sel, arguments: A) -> R {
    // SAFETY: The caller vouches for the message, and the messenger returns `R` as the C calling convention does.
    unsafe { A::send_through(messenger_answering(size_of::<R>()), receiver, selector, arguments) }
}

// `struct objc_super` of <objc/message.h>.
#[repr(C)]
struct SuperclassReceiver {
    receiver: *mut c_void,
    superclass: *mut c_void,
}

/// Sends a message that answers nothing to the receiver as its superclass implements it, as `[super ...]` does.
///
/// # Safety
///
/// The receiver must be a live object of a subclass of the superclass, which answers the selector with a method that
/// takes these arguments and returns nothing.
pub(crate) unsafe fn send_to_superclass<A: MessageArguments>(
    receiver: *mut c_void,
    superclass: Class,
    selector: Sel,
    arguments: A,
) {
    let mut superclass_receiver = SuperclassReceiver {
        receiver,
        superclass: superclass.as_ptr(),
    };
    // SAFETY: `objc_msgSendSuper` takes the receiver and the class to look the method up from, and the caller vouches
    // for the message.
    unsafe {
        A::send_through::<()>(
            objc_msgSendSuper,
            (&raw mut superclass_receiver).cast(),
            selector,
            arguments,
        );
    }
}

/// An object as a block or a method is passed it, of which it holds no reference. It is live for the call, and is
/// null for nil.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct RawId(*mut c_void);

impl RawId {
    pub fn as_ptr(self) -> *mut c_void {
        self.0
    }

    pub fn is_nil(self) -> bool {
        self.0.is_null()
    }
}

/// An object of which this holds one reference.
#[derive(Debug, PartialEq, Eq)]
pub struct Id(NonNull<c_void>);

impl Id {
    /// Takes over a reference the caller owns, as one that `alloc`, `new`, `copy` or a `Create` function answers.
    ///
    /// # Safety
    ///
    /// A non-null object must be live, with a reference that the caller hands over.
    pub unsafe fn adopt(object: *mut c_void) -> Option<Id> {
        NonNull::new(object).map(Id)
    }

    /// Takes a reference of its own to an object, as one that an autoreleasing message answers.
    ///
    /// # Safety
    ///
    /// A non-null object must be live.
    pub unsafe fn retain(object: *mut c_void) -> Option<Id> {
        // SAFETY: The caller passes a live object.
        NonNull::new(object).map(|object| Id(NonNull::new(unsafe { objc_retain(object.as_ptr()) }).expect("an object")))
    }

    pub fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    pub fn responds_to(&self, selector: Sel) -> bool {
        // SAFETY: Every object answers `respondsToSelector:`.
        unsafe { send::<_, ObjcBool>(self.as_ptr(), sel!("respondsToSelector:"), (selector,)) != 0 }
    }
}

impl Clone for Id {
    fn clone(&self) -> Self {
        // SAFETY: This holds a reference to a live object.
        unsafe { Id::retain(self.as_ptr()) }.expect("an object")
    }
}

impl Drop for Id {
    fn drop(&mut self) {
        // SAFETY: This gives up the reference it holds.
        unsafe { objc_release(self.as_ptr()) };
    }
}

/// An object of which this holds one reference, which any thread may hold, use and release, as its class allows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadSafeId(Id);

// SAFETY: Whoever made this vouched that the object may be used and released on any thread.
unsafe impl Send for ThreadSafeId {}
// SAFETY: As above.
unsafe impl Sync for ThreadSafeId {}

impl ThreadSafeId {
    /// Vouches for an object that it may be used from any thread, such as one that is made on one thread and that
    /// callbacks are passed on another.
    ///
    /// # Safety
    ///
    /// The class of the object must allow it to be retained, released and deallocated on any thread, and to be sent
    /// `respondsToSelector:` on any thread. Every other message sent to it on another thread must be one that the
    /// class allows there.
    pub unsafe fn new(object: Id) -> Self {
        Self(object)
    }
}

impl Deref for ThreadSafeId {
    type Target = Id;

    fn deref(&self) -> &Id {
        &self.0
    }
}

/// Drains the objects that are autoreleased while it is held, as `@autoreleasepool` does.
pub struct AutoreleasePool(*mut c_void);

impl AutoreleasePool {
    pub fn push() -> Self {
        // SAFETY: A pool is popped in the order it was pushed, as this is dropped.
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for AutoreleasePool {
    fn drop(&mut self) {
        // SAFETY: The pool was pushed by this, and pools nested in it were popped before.
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{foundation_class, string};

    // NSCalendarUnit of <Foundation/NSCalendar.h>.
    const YEAR: usize = 1 << 2;
    const MONTH: usize = 1 << 3;
    const DAY: usize = 1 << 4;
    const HOUR: usize = 1 << 5;
    const MINUTE: usize = 1 << 6;
    const SECOND: usize = 1 << 7;

    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Rect {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    }

    // SAFETY: The struct is laid out as CGRect, whose points and sizes are pairs of doubles.
    unsafe impl Encode for Rect {
        const ENCODING: &'static str = "{CGRect={CGPoint=dd}{CGSize=dd}}";
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct AffineTransformStruct {
        m11: f64,
        m12: f64,
        m21: f64,
        m22: f64,
        t_x: f64,
        t_y: f64,
    }

    // SAFETY: The struct is laid out as NSAffineTransformStruct.
    unsafe impl Encode for AffineTransformStruct {
        const ENCODING: &'static str = "{?=dddddd}";
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Range {
        location: usize,
        length: usize,
    }

    // SAFETY: The struct is laid out as NSRange.
    unsafe impl Encode for Range {
        const ENCODING: &'static str = "{_NSRange=QQ}";
    }

    #[test]
    fn sends_a_message_of_eight_arguments() {
        let _pool = AutoreleasePool::push();
        // SAFETY: Each message is declared by NSCalendar, NSTimeZone and NSString as it is sent.
        unsafe {
            let calendar: *mut c_void = send(
                foundation_class(c"NSCalendar").as_ptr(),
                sel!("calendarWithIdentifier:"),
                (string(c"gregorian").as_ptr(),),
            );
            assert!(!calendar.is_null());
            let utc: *mut c_void = send(
                foundation_class(c"NSTimeZone").as_ptr(),
                sel!("timeZoneForSecondsFromGMT:"),
                (0isize,),
            );
            send::<_, ()>(calendar, sel!("setTimeZone:"), (utc,));
            let date: *mut c_void = send(
                calendar,
                sel!("dateWithEra:year:month:day:hour:minute:second:nanosecond:"),
                (1isize, 2026isize, 12isize, 18isize, 13isize, 45isize, 30isize, 0isize),
            );
            assert!(!date.is_null());
            let component = |unit: usize| send::<_, isize>(calendar, sel!("component:fromDate:"), (unit, date));
            assert_eq!(
                [YEAR, MONTH, DAY, HOUR, MINUTE, SECOND].map(component),
                [2026, 12, 18, 13, 45, 30]
            );
        }
    }

    #[test]
    fn sends_and_answers_a_struct_of_four_doubles() {
        let _pool = AutoreleasePool::push();
        let rect = Rect {
            x: 1.5,
            y: -2.0,
            width: 640.0,
            height: 480.25,
        };
        // SAFETY: `+valueWithRect:` takes an NSRect, and `-rectValue` answers one.
        unsafe {
            let value: *mut c_void = send(foundation_class(c"NSValue").as_ptr(), sel!("valueWithRect:"), (rect,));
            assert_eq!(send::<_, Rect>(value, sel!("rectValue"), ()), rect);
        }
    }

    #[test]
    fn sends_and_answers_a_struct_that_is_passed_in_memory() {
        let _pool = AutoreleasePool::push();
        let transform = AffineTransformStruct {
            m11: 1.0,
            m12: 2.0,
            m21: 3.0,
            m22: 4.0,
            t_x: 5.0,
            t_y: 6.0,
        };
        // SAFETY: `-setTransformStruct:` takes an NSAffineTransformStruct, and `-transformStruct` answers one.
        unsafe {
            let affine_transform: *mut c_void =
                send(foundation_class(c"NSAffineTransform").as_ptr(), sel!("transform"), ());
            send::<_, ()>(affine_transform, sel!("setTransformStruct:"), (transform,));
            assert_eq!(
                send::<_, AffineTransformStruct>(affine_transform, sel!("transformStruct"), ()),
                transform
            );
        }
    }

    #[test]
    fn answers_a_struct_of_two_integers_for_four_arguments() {
        let _pool = AutoreleasePool::push();
        let haystack = string(c"hello ladybird");
        let needle = string(c"lady");
        // SAFETY: `-rangeOfString:options:range:locale:` takes a string, options, a range and a locale, which can be
        // nil, and answers a range.
        let found = unsafe {
            send::<_, Range>(
                haystack.as_ptr(),
                sel!("rangeOfString:options:range:locale:"),
                (
                    needle.as_ptr(),
                    0usize,
                    Range {
                        location: 0,
                        length: 14,
                    },
                    std::ptr::null_mut::<c_void>(),
                ),
            )
        };
        assert_eq!(found, Range { location: 6, length: 4 });
    }

    #[test]
    fn selector_has_its_name() {
        assert_eq!(sel!("stream:handleEvent:").name(), c"stream:handleEvent:");
        assert_eq!(sel!("description"), sel!("description"));
    }

    #[test]
    fn thread_safe_object_is_used_and_released_on_another_thread() {
        let object = foundation_class(c"NSObject").new_object();
        // SAFETY: An NSObject may be retained, released and asked what it responds to on any thread.
        let object = unsafe { ThreadSafeId::new(object) };
        let copy = object.clone();
        let responds = std::thread::spawn(move || copy.responds_to(sel!("description")))
            .join()
            .expect("the thread finishes");
        assert!(responds);
        assert!(!object.responds_to(sel!("selectorThatNoObjectAnswers")));
    }
}
