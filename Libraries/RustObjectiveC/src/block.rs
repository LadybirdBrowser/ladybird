/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Blocks that run Rust closures, for the methods and functions that take a block and may keep a copy of it to call
//! later, on any thread.
//!
//! A block is laid out as the compiler lays out a literal that captures one value, the closure, and is copied to the
//! heap as soon as it is made, so that from then on only the block runtime copies and releases it:
//! - The block runtime moves the literal into its heap copy as bytes, which is how Rust moves a value, so the copy
//!   helper has nothing to do. The dispose helper drops the closure once the last copy is released, so it is dropped
//!   exactly once, whether or not anything ever called the block.
//! - Whoever holds a copy may call it on any thread, more than once, and from several threads at the same time, so a
//!   closure that [`Block::new`] takes is `Fn + Send + Sync`. A closure that [`Block::once`] takes is `FnOnce + Send`:
//!   the first call takes it out of a mutex, and later calls do nothing.
//! - The signature is the encoding of the arguments of the closure, which the runtime and some callers read.
//! - A closure that panics aborts the process, as a panic does not unwind out of a function that C calls.

use crate::encoding::Encode;
use crate::signature::Signature;
use std::alloc::{Layout, handle_alloc_error};
use std::ffi::{c_char, c_void};
use std::marker::PhantomData;
use std::mem::ManuallyDrop;
use std::ptr::NonNull;
use std::sync::{Mutex, PoisonError};

// The flags of a block literal, from the Blocks ABI.
const BLOCK_HAS_COPY_DISPOSE: i32 = 1 << 25;
const BLOCK_HAS_SIGNATURE: i32 = 1 << 30;

// The block runtime is part of libSystem, which every process links.
unsafe extern "C" {
    static _NSConcreteStackBlock: [*const c_void; 32];
    fn _Block_copy(block: *const c_void) -> *mut c_void;
    fn _Block_release(block: *const c_void);
}

// `struct Block_literal_1` of the Blocks ABI, which captures the closure.
#[repr(C)]
struct BlockLiteral<F> {
    isa: *const c_void,
    flags: i32,
    reserved: i32,
    invoke: *const c_void,
    descriptor: &'static BlockDescriptor,
    closure: ManuallyDrop<F>,
}

// `struct Block_descriptor_1` of the Blocks ABI, with the copy and dispose helpers and the signature.
#[repr(C)]
struct BlockDescriptor {
    reserved: usize,
    size: usize,
    copy: unsafe extern "C" fn(*mut c_void, *const c_void),
    dispose: unsafe extern "C" fn(*const c_void),
    signature: *const c_char,
}

struct BlockParts<F, S>(PhantomData<(F, S)>);

impl<F, S: Signature> BlockParts<F, S> {
    const DESCRIPTOR: &'static BlockDescriptor = &BlockDescriptor {
        reserved: 0,
        size: size_of::<BlockLiteral<F>>(),
        copy: copy_closure,
        dispose: dispose_closure::<F>,
        signature: S::BLOCK_ENCODING.as_c_str().as_ptr(),
    };
}

/// The block runtime moved the closure into the heap copy as bytes, which moved it.
unsafe extern "C" fn copy_closure(_destination: *mut c_void, _source: *const c_void) {}

unsafe extern "C" fn dispose_closure<F>(block: *const c_void) {
    let literal = block.cast::<BlockLiteral<F>>().cast_mut();
    // SAFETY: The block runtime disposes of a heap copy once, after its last release, which is when nothing calls the
    // closure anymore.
    unsafe { ManuallyDrop::drop(&mut (*literal).closure) };
}

/// A block of which this holds one reference, which runs a Rust closure that takes the arguments of `S`, as
/// `Block<fn(RawId)>` does for a `void (^)(NSError *)`.
pub struct Block<S: Signature> {
    block: NonNull<c_void>,
    signature: PhantomData<S>,
}

// SAFETY: The closure of a block is `Send + Sync`, or is behind a mutex, and the block runtime counts references
// atomically.
unsafe impl<S: Signature> Send for Block<S> {}
// SAFETY: As above.
unsafe impl<S: Signature> Sync for Block<S> {}

impl<S: Signature> Block<S> {
    /// A block that runs the closure every time it is called.
    pub fn new<F: BlockFunction<S>>(closure: F) -> Self {
        const {
            assert!(
                align_of::<F>() <= 16,
                "the block runtime aligns a heap copy of a block to 16 bytes"
            );
        };
        let literal = BlockLiteral {
            isa: (&raw const _NSConcreteStackBlock).cast(),
            flags: BLOCK_HAS_COPY_DISPOSE | BLOCK_HAS_SIGNATURE,
            reserved: 0,
            invoke: F::invoke_function(),
            descriptor: BlockParts::<F, S>::DESCRIPTOR,
            closure: ManuallyDrop::new(closure),
        };
        // SAFETY: The literal is laid out as a block on the stack, and its invoke function and descriptor are those of
        // its closure.
        let copied = unsafe { _Block_copy((&raw const literal).cast()) };
        let Some(block) = NonNull::new(copied) else {
            drop(ManuallyDrop::into_inner(literal.closure));
            handle_alloc_error(Layout::new::<BlockLiteral<F>>());
        };
        Self {
            block,
            signature: PhantomData,
        }
    }

    /// A block that runs the closure the first time it is called, and does nothing when it is called again.
    pub fn once<F: OnceBlockFunction<S>>(closure: F) -> Self {
        closure.into_block()
    }

    pub fn as_ptr(&self) -> *mut c_void {
        self.block.as_ptr()
    }
}

impl<S: Signature> Clone for Block<S> {
    fn clone(&self) -> Self {
        // SAFETY: Copying a heap block adds a reference to it.
        let block = unsafe { _Block_copy(self.as_ptr()) };
        Self {
            block: NonNull::new(block).expect("a copied block"),
            signature: PhantomData,
        }
    }
}

impl<S: Signature> Drop for Block<S> {
    fn drop(&mut self) {
        // SAFETY: This gives up the reference it holds.
        unsafe { _Block_release(self.as_ptr()) };
    }
}

mod sealed {
    pub trait Function<S> {}
    pub trait OnceFunction<S> {}
}

/// A closure that a block runs every time it is called: `Fn` of the arguments of `S`, and `Send + Sync + 'static`.
pub trait BlockFunction<S: Signature>: sealed::Function<S> + Send + Sync + Sized + 'static {
    /// The function that the block runtime calls with the block and the arguments.
    #[doc(hidden)]
    fn invoke_function() -> *const c_void;
}

/// A closure that a block runs the first time it is called: `FnOnce` of the arguments of `S`, and `Send + 'static`.
pub trait OnceBlockFunction<S: Signature>: sealed::OnceFunction<S> + Send + Sized + 'static {
    #[doc(hidden)]
    fn into_block(self) -> Block<S>;
}

macro_rules! block_functions {
    ($($argument:ident: $type:ident),*) => {
        impl<Function, $($type: Encode),*> sealed::Function<fn($($type),*)> for Function
        where
            Function: Fn($($type),*) + Send + Sync + 'static
        {
        }

        impl<Function, $($type: Encode),*> BlockFunction<fn($($type),*)> for Function
        where
            Function: Fn($($type),*) + Send + Sync + 'static
        {
            fn invoke_function() -> *const c_void {
                unsafe extern "C" fn invoke<Function: Fn($($type),*), $($type),*>(
                    literal: *const BlockLiteral<Function>,
                    $($argument: $type),*
                ) {
                    // SAFETY: The block runtime calls a block with the block itself, whose closure lives until the
                    // block is disposed of.
                    let closure: &Function = unsafe { &(*literal).closure };
                    closure($($argument),*);
                }
                invoke::<Self, $($type),*> as *const c_void
            }
        }

        impl<Function, $($type: Encode),*> sealed::OnceFunction<fn($($type),*)> for Function
        where
            Function: FnOnce($($type),*) + Send + 'static
        {
        }

        impl<Function, $($type: Encode),*> OnceBlockFunction<fn($($type),*)> for Function
        where
            Function: FnOnce($($type),*) + Send + 'static
        {
            fn into_block(self) -> Block<fn($($type),*)> {
                let closure = Mutex::new(Some(self));
                Block::new(move |$($argument: $type),*| {
                    let taken = closure.lock().unwrap_or_else(PoisonError::into_inner).take();
                    if let Some(closure) = taken {
                        closure($($argument),*);
                    }
                })
            }
        }
    };
}

block_functions!();
block_functions!(a: A);
block_functions!(a: A, b: B);
block_functions!(a: A, b: B, c: C);
block_functions!(a: A, b: B, c: C, d: D);
block_functions!(a: A, b: B, c: C, d: D, e: E);
block_functions!(a: A, b: B, c: C, d: D, e: E, f: F);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::Bool;
    use crate::runtime::{AutoreleasePool, Id, RawId, send};
    use crate::sel;
    use crate::test_support::{DropCount, foundation_class, number};
    use std::ffi::CStr;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    unsafe extern "C" {
        fn _Block_signature(block: *mut c_void) -> *const c_char;
    }

    // NSEnumerationConcurrent of <Foundation/NSObjCRuntime.h>.
    const ENUMERATE_CONCURRENTLY: usize = 1;

    fn array_of_numbers(values: &[isize]) -> Id {
        let numbers: Vec<Id> = values.iter().map(|&value| number(value)).collect();
        let pointers: Vec<*mut c_void> = numbers.iter().map(Id::as_ptr).collect();
        // SAFETY: `-initWithObjects:count:` takes a C array of objects and its length, and retains each.
        unsafe {
            let allocated: *mut c_void = send(foundation_class(c"NSArray").as_ptr(), sel!("alloc"), ());
            Id::adopt(send(
                allocated,
                sel!("initWithObjects:count:"),
                (pointers.as_ptr(), pointers.len()),
            ))
            .expect("an array")
        }
    }

    fn integer_value_of(object: RawId) -> isize {
        // SAFETY: The object is an NSNumber, which answers `-integerValue`.
        unsafe { send(object.as_ptr(), sel!("integerValue"), ()) }
    }

    #[test]
    fn foundation_calls_a_block_for_each_object_until_it_stops() {
        let drops = DropCount::default();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let block = Block::<fn(RawId, usize, *mut Bool)>::new({
            let seen = seen.clone();
            let token = drops.token();
            move |object: RawId, index: usize, stop: *mut Bool| {
                let _ = &token;
                seen.lock().unwrap().push((index, integer_value_of(object)));
                if index == 1 {
                    // SAFETY: The enumeration passes a BOOL to set to stop it.
                    unsafe { stop.write(Bool::YES) };
                }
            }
        });
        let array = array_of_numbers(&[10, 20, 30]);
        // SAFETY: `-enumerateObjectsUsingBlock:` takes a block that takes an object, its index, and a BOOL to stop.
        unsafe { send::<_, ()>(array.as_ptr(), sel!("enumerateObjectsUsingBlock:"), (block.as_ptr(),)) };
        assert_eq!(*seen.lock().unwrap(), [(0, 10), (1, 20)]);
        assert_eq!(drops.count(), 0);
        drop(block);
        assert_eq!(drops.count(), 1);
    }

    #[test]
    fn foundation_calls_a_block_on_several_threads_at_once() {
        let sum = Arc::new(AtomicUsize::new(0));
        let block = Block::<fn(RawId, usize, *mut Bool)>::new({
            let sum = sum.clone();
            move |object: RawId, _index: usize, _stop: *mut Bool| {
                let value = usize::try_from(integer_value_of(object)).expect("a positive number");
                sum.fetch_add(value, Ordering::Relaxed);
            }
        });
        let array = array_of_numbers(&(1..=1000).collect::<Vec<_>>());
        // SAFETY: `-enumerateObjectsWithOptions:usingBlock:` takes options and the block of
        // `-enumerateObjectsUsingBlock:`.
        unsafe {
            send::<_, ()>(
                array.as_ptr(),
                sel!("enumerateObjectsWithOptions:usingBlock:"),
                (ENUMERATE_CONCURRENTLY, block.as_ptr()),
            );
        }
        assert_eq!(sum.load(Ordering::Relaxed), 1000 * 1001 / 2);
    }

    #[test]
    fn block_that_is_kept_and_released_without_being_called_drops_its_closure_once() {
        let drops = DropCount::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let pool = AutoreleasePool::push();
        let block = Block::<fn()>::new({
            let token = drops.token();
            let calls = calls.clone();
            move || {
                let _ = &token;
                calls.fetch_add(1, Ordering::Relaxed);
            }
        });
        let copy = block.clone();
        // SAFETY: `+blockOperationWithBlock:` takes a block that takes nothing, and copies it.
        let operation: *mut c_void = unsafe {
            send(
                foundation_class(c"NSBlockOperation").as_ptr(),
                sel!("blockOperationWithBlock:"),
                (block.as_ptr(),),
            )
        };
        assert!(!operation.is_null());
        drop(block);
        drop(copy);
        assert_eq!(drops.count(), 0, "the autoreleased operation holds a copy");
        drop(pool);
        assert_eq!(drops.count(), 1);
        assert_eq!(calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn once_block_runs_its_closure_the_first_time_it_is_called() {
        let drops = DropCount::default();
        let indices = Arc::new(Mutex::new(Vec::new()));
        let block = Block::<fn(RawId, usize, *mut Bool)>::once({
            let token = drops.token();
            let indices = indices.clone();
            move |_object: RawId, index: usize, _stop: *mut Bool| {
                drop(token);
                indices.lock().unwrap().push(index);
            }
        });
        let array = array_of_numbers(&[1, 2, 3]);
        // SAFETY: As in `foundation_calls_a_block_for_each_object_until_it_stops`.
        unsafe { send::<_, ()>(array.as_ptr(), sel!("enumerateObjectsUsingBlock:"), (block.as_ptr(),)) };
        assert_eq!(*indices.lock().unwrap(), [0]);
        assert_eq!(drops.count(), 1, "the closure is dropped as it runs");
        drop(block);
        assert_eq!(drops.count(), 1);
    }

    #[test]
    fn once_block_that_is_never_called_drops_its_closure() {
        let drops = DropCount::default();
        let block = Block::<fn(RawId)>::once({
            let token = drops.token();
            move |_error: RawId| drop(token)
        });
        drop(block);
        assert_eq!(drops.count(), 1);
    }

    #[test]
    fn runtime_reports_the_signature_of_a_block() {
        let block = Block::<fn(RawId, usize, *mut Bool)>::new(|_: RawId, _: usize, _: *mut Bool| {});
        // SAFETY: The block has a signature, which the block runtime answers.
        let signature = unsafe { CStr::from_ptr(_Block_signature(block.as_ptr())) };
        assert_eq!(signature, c"v32@?0@8Q16^v24");
        // SAFETY: `+signatureWithObjCTypes:` takes an encoding, and `-numberOfArguments` and `-methodReturnType` answer
        // what it describes.
        unsafe {
            let method_signature: *mut c_void = send(
                foundation_class(c"NSMethodSignature").as_ptr(),
                sel!("signatureWithObjCTypes:"),
                (signature.as_ptr(),),
            );
            assert!(!method_signature.is_null());
            assert_eq!(send::<_, usize>(method_signature, sel!("numberOfArguments"), ()), 4);
            let return_type: *const c_char = send(method_signature, sel!("methodReturnType"), ());
            assert_eq!(CStr::from_ptr(return_type), c"v");
        }

        let completion_handler = Block::<fn(RawId, RawId)>::new(|_: RawId, _: RawId| {});
        // SAFETY: As above.
        let signature = unsafe { CStr::from_ptr(_Block_signature(completion_handler.as_ptr())) };
        assert_eq!(signature, c"v24@?0@8@16");
    }
}
