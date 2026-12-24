/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Dispatch queues, which Objective-C APIs call back on, and which run Rust closures.
//!
//! A queue counts its references as an object does, and any thread may submit work to it. Work holds the queue it was
//! submitted to until it has run, so releasing a queue never discards its work, and releasing a suspended or inactive
//! queue is a fault that libdispatch crashes on, which is why this makes neither. A closure is submitted as a block,
//! so it is dropped once libdispatch releases the work: after it ran, or without running where the work was
//! cancelled.

use crate::block::Block;
use std::ffi::{CStr, c_char, c_void};
use std::ptr::NonNull;

// `struct dispatch_queue_s`, which is only ever used through pointers.
#[repr(C)]
struct DispatchQueueObject {
    _opaque: [u8; 0],
}

// `DISPATCH_AUTORELEASE_FREQUENCY_WORK_ITEM` of <dispatch/queue.h>.
const AUTORELEASE_FREQUENCY_WORK_ITEM: usize = 1;

// libdispatch is part of libSystem, which every process links.
unsafe extern "C" {
    static _dispatch_main_q: DispatchQueueObject;
    fn dispatch_queue_attr_make_with_autorelease_frequency(attributes: *mut c_void, frequency: usize) -> *mut c_void;
    fn dispatch_queue_create(label: *const c_char, attributes: *mut c_void) -> *mut c_void;
    fn dispatch_retain(object: *mut c_void);
    fn dispatch_release(object: *mut c_void);
    fn dispatch_async(queue: *mut c_void, block: *mut c_void);
}

/// A dispatch queue of which this holds one reference.
#[derive(Debug, PartialEq, Eq)]
pub struct DispatchQueue(NonNull<c_void>);

// SAFETY: libdispatch counts the references of a queue atomically, and lets any thread submit work to it.
unsafe impl Send for DispatchQueue {}
// SAFETY: As above.
unsafe impl Sync for DispatchQueue {}

impl DispatchQueue {
    /// A new queue that runs one piece of work at a time, in the order they were submitted, each in an autorelease pool
    /// of its own. The label names the queue in debuggers and crash reports.
    pub fn new_serial(label: &'static CStr) -> Self {
        // SAFETY: Null attributes are those of a serial queue, and the frequency is one of libdispatch's.
        let attributes = unsafe {
            dispatch_queue_attr_make_with_autorelease_frequency(std::ptr::null_mut(), AUTORELEASE_FREQUENCY_WORK_ITEM)
        };
        // SAFETY: The label lives for as long as the process, and the attributes are those of a serial queue.
        let queue = unsafe { dispatch_queue_create(label.as_ptr(), attributes) };
        Self(NonNull::new(queue).expect("a new dispatch queue"))
    }

    /// The queue of the main thread, which only runs work while the main thread drains it.
    pub fn main() -> Self {
        let queue = (&raw const _dispatch_main_q).cast_mut().cast::<c_void>();
        // SAFETY: The main queue lives for as long as the process, and references to it are not counted.
        unsafe { dispatch_retain(queue) };
        Self(NonNull::new(queue).expect("the main queue"))
    }

    /// The `dispatch_queue_t` to pass to a message or a function.
    pub fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// Runs the closure on the queue, after the work that was submitted to it before.
    pub fn run_async(&self, work: impl FnOnce() + Send + 'static) {
        let block = Block::<fn()>::once(work);
        // SAFETY: The queue is live, and libdispatch copies the block, which takes nothing.
        unsafe { dispatch_async(self.as_ptr(), block.as_ptr()) };
    }
}

impl Clone for DispatchQueue {
    fn clone(&self) -> Self {
        // SAFETY: This holds a reference to a live queue.
        unsafe { dispatch_retain(self.as_ptr()) };
        Self(self.0)
    }
}

impl Drop for DispatchQueue {
    fn drop(&mut self) {
        // SAFETY: This gives up the reference it holds.
        unsafe { dispatch_release(self.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{AutoreleasePool, send};
    use crate::sel;
    use crate::test_support::{DropCount, foundation_class};
    use std::sync::mpsc;
    use std::time::Duration;

    const PATIENCE: Duration = Duration::from_secs(10);

    unsafe extern "C" {
        fn dispatch_queue_set_specific(
            queue: *mut c_void,
            key: *const c_void,
            context: *mut c_void,
            destructor: Option<unsafe extern "C" fn(*mut c_void)>,
        );
        fn dispatch_get_specific(key: *const c_void) -> *mut c_void;
        fn dispatch_block_create(flags: usize, block: *mut c_void) -> *mut c_void;
        fn dispatch_block_cancel(block: *mut c_void);
        fn _Block_release(block: *const c_void);
    }

    #[test]
    fn serial_queue_runs_closures_in_order_on_another_thread() {
        let queue = DispatchQueue::new_serial(c"org.ladybird.objc.test.serial");
        let (sender, receiver) = mpsc::channel();
        for index in 0..100 {
            let sender = sender.clone();
            queue.run_async(move || sender.send((index, std::thread::current().id())).unwrap());
        }
        let received: Vec<_> = (0..100).map(|_| receiver.recv_timeout(PATIENCE).unwrap()).collect();
        assert_eq!(
            received.iter().map(|&(index, _)| index).collect::<Vec<_>>(),
            (0..100).collect::<Vec<_>>()
        );
        assert!(
            received
                .iter()
                .all(|&(_, thread)| thread != std::thread::current().id())
        );
    }

    #[test]
    fn operation_queue_runs_its_operations_on_the_queue_it_is_given() {
        static KEY: u8 = 0;
        let marker = c"underlying queue".as_ptr().cast_mut().cast::<c_void>();
        let queue = DispatchQueue::new_serial(c"org.ladybird.objc.test.underlying");
        // SAFETY: The key and the marker live for as long as the process, so nothing has to destroy the marker.
        unsafe { dispatch_queue_set_specific(queue.as_ptr(), (&raw const KEY).cast(), marker, None) };

        let _pool = AutoreleasePool::push();
        let operation_queue = foundation_class(c"NSOperationQueue").new_object();
        let (sender, receiver) = mpsc::channel();
        let operation = Block::<fn()>::once(move || {
            // SAFETY: The key is the address of a static.
            let marker_of_current_queue = unsafe { dispatch_get_specific((&raw const KEY).cast()) };
            sender.send(marker_of_current_queue.addr()).unwrap();
        });
        // SAFETY: `-setUnderlyingQueue:` takes a dispatch queue, `-underlyingQueue` answers it, and
        // `-addOperationWithBlock:` takes a block that takes nothing.
        unsafe {
            send::<_, ()>(operation_queue.as_ptr(), sel!("setUnderlyingQueue:"), (queue.as_ptr(),));
            let underlying_queue: *mut c_void = send(operation_queue.as_ptr(), sel!("underlyingQueue"), ());
            assert_eq!(underlying_queue, queue.as_ptr());
            send::<_, ()>(
                operation_queue.as_ptr(),
                sel!("addOperationWithBlock:"),
                (operation.as_ptr(),),
            );
        }
        assert_eq!(receiver.recv_timeout(PATIENCE).unwrap(), marker.addr());
    }

    #[test]
    fn main_queue_is_the_one_foundation_runs_main_operations_on() {
        let _pool = AutoreleasePool::push();
        // SAFETY: `+mainQueue` takes nothing, and `-underlyingQueue` answers a dispatch queue.
        let underlying_queue: *mut c_void = unsafe {
            let main_operation_queue: *mut c_void =
                send(foundation_class(c"NSOperationQueue").as_ptr(), sel!("mainQueue"), ());
            send(main_operation_queue, sel!("underlyingQueue"), ())
        };
        let main_queue = DispatchQueue::main();
        assert_eq!(underlying_queue, main_queue.as_ptr());
        assert_eq!(main_queue.clone(), main_queue);
    }

    #[test]
    fn closure_runs_and_is_dropped_once_after_its_queue_is_released() {
        let drops = DropCount::default();
        let queue = DispatchQueue::new_serial(c"org.ladybird.objc.test.released");
        let (gate_opener, gate) = mpsc::channel::<()>();
        let (sender, receiver) = mpsc::channel();
        queue.run_async(move || gate.recv_timeout(PATIENCE).unwrap());
        queue.run_async({
            let token = drops.token();
            move || {
                let _ = &token;
                sender.send(()).unwrap();
            }
        });
        drop(queue);
        assert_eq!(drops.count(), 0);
        gate_opener.send(()).unwrap();
        receiver.recv_timeout(PATIENCE).unwrap();
        assert!(drops.wait_for_count(1, PATIENCE));
    }

    #[test]
    fn cancelled_work_drops_its_closure_without_running_it() {
        let drops = DropCount::default();
        let queue = DispatchQueue::new_serial(c"org.ladybird.objc.test.cancelled");
        let (gate_opener, gate) = mpsc::channel::<()>();
        queue.run_async(move || gate.recv_timeout(PATIENCE).unwrap());

        let (sender, receiver) = mpsc::channel::<()>();
        let work = Block::<fn()>::once({
            let token = drops.token();
            move || {
                drop(token);
                sender.send(()).unwrap();
            }
        });
        // SAFETY: `dispatch_block_create` copies the block into work that can be cancelled, and answers it with a
        // reference that this releases. `dispatch_async` copies that in turn.
        unsafe {
            let cancellable = dispatch_block_create(0, work.as_ptr());
            dispatch_async(queue.as_ptr(), cancellable);
            dispatch_block_cancel(cancellable);
            _Block_release(cancellable);
        }
        drop(work);
        drop(queue);
        assert_eq!(drops.count(), 0, "the queue holds the work");
        gate_opener.send(()).unwrap();
        assert!(drops.wait_for_count(1, PATIENCE));
        assert!(receiver.try_recv().is_err(), "cancelled work does not run");
    }
}
