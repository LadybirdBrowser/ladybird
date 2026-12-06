/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Calls into WebAssembly that host functions can suspend. Each runs on a native stack of its own, which stays as it
//! is while the call is suspended, so that the thread's own stack goes on with other work and the call carries on
//! later from where it was. Host functions never run on such a stack: the call goes to the thread's stack for each
//! one, so a suspended stack holds WebAssembly's frames and the runtime's own, and nothing of the embedder's.
//!
//! The store keeps some of its state per native stack: the entries into the interpreter, which a trap leaves through,
//! the lowest address a frame may reach, and the large call images. Whatever moves the store's code to another stack
//! makes that state the other stack's.

#[cfg(feature = "libgc")]
use super::heap::Visitor;
use super::{
    CANNOT_SUSPEND, FunctionAddress, FunctionKind, MarkedValues, STACK_RESERVE, Store, Trap, Value, interpreter, jit,
};
use crate::abi::EntryRecord;
use crate::rust_panic::abort_on_panic;
#[cfg(any(feature = "libgc", test))]
use ak::secondary_stack::stack_pointer_left_by_call_on_stack;
use ak::secondary_stack::{Stack, call_closure_on_stack, switch_stacks};
use core::ffi::c_void;
use core::ptr::NonNull;
#[cfg(feature = "libgc")]
use libgc_api::capi::GCHeap;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::Ordering;

/// The size of the stack of a suspendable call, so that code recurses about as far in one as it does on the stack of
/// a process's main thread.
const STACK_SIZE: usize = 8 * 1024 * 1024;

/// How many suspendable calls of a store can be in progress at once. Each has a stack, so this bounds the address
/// space a store's calls take up.
const MAX_CALLS_IN_PROGRESS: usize = 1024;

/// How many stacks a store keeps for its next suspendable calls.
const MAX_IDLE_STACKS: usize = 4;

/// The bytes at the top of a trimmed stack that stay memory. The rest goes back to the system.
const MEMORY_OF_A_TRIMMED_STACK: usize = 64 * 1024;

/// The store has as many suspendable calls in progress as it can have, or the system has no address space left for
/// the stack of another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoStack;

/// How far a suspendable call got.
pub enum Progress {
    /// The call ended, with its results or the trap that ended it.
    Finished(Result<MarkedValues, Trap>),
    /// A host function suspended the call, which is in the slot it was started or resumed with.
    Suspended,
}

/// Where a call is while it is suspended: the store puts it there before it returns from starting or resuming it, and
/// takes it from there to resume it, so a suspended call is never anywhere that `trace()` does not reach. The slot is
/// that call's alone until the call ends, though it holds none while the call runs. Dropping a slot abandons the call
/// in it: its stack goes back to the store, and nothing on it runs again.
#[derive(Default)]
pub struct SuspendedCallSlot(Cell<Option<CallOwner>>);

impl SuspendedCallSlot {
    /// Visits the cells that the stack of the call in the slot may refer to, which a collection then keeps, and
    /// leaves where they are. Nothing else visits them: a collection that runs while nothing calls this for the slot
    /// frees what only that stack refers to.
    ///
    /// # Safety
    ///
    /// The LibGC heap of the call's store must be live, and this called on the thread that owns it, from the visit of
    /// a cell of that heap, with the visitor that visit was given.
    #[cfg(feature = "libgc")]
    pub unsafe fn trace(&self, visitor: &Visitor) {
        let Some(call) = self.call() else {
            return;
        };
        // SAFETY: The call is live while the slot owns it, and nothing runs on the stack of a suspended call. The
        //         caller keeps the rest of the contract.
        unsafe {
            assert!(!(*call).heap.is_null(), "only the cells of a LibGC heap are visited");
            let (words, count) = Call::words_of_suspended_stack(call);
            visitor.visit_conservatively(&*(*call).heap, words, count);
        }
    }

    /// Abandons the call in the slot, if it holds one, as dropping the slot does.
    pub fn abandon(&self) {
        drop(self.0.take());
    }

    fn call(&self) -> Option<*mut Call> {
        let owner = self.0.take();
        let call = owner.as_ref().map(CallOwner::as_ptr);
        self.0.set(owner);
        call
    }

    fn put(&self, owner: CallOwner) {
        let previous = self.0.replace(Some(owner));
        assert!(previous.is_none(), "a slot holds one call");
    }

    fn take(&self) -> CallOwner {
        self.0.take().expect("the slot holds a suspended call")
    }
}

/// What owns a call from when it starts until it ends or is abandoned.
struct CallOwner(NonNull<Call>);

impl CallOwner {
    fn new(call: Call) -> Self {
        Self(NonNull::from(Box::leak(Box::new(call))))
    }

    fn as_ptr(&self) -> *mut Call {
        self.0.as_ptr()
    }
}

impl Drop for CallOwner {
    fn drop(&mut self) {
        // SAFETY: The call was a box's, and nothing uses a call that ended or was abandoned.
        drop(unsafe { Box::from_raw(self.0.as_ptr()) });
    }
}

/// The stacks a store keeps for its next suspendable calls, and how many of its calls have one.
#[derive(Default)]
struct StackPool {
    /// The idle stack that was given back last, which the next call takes. It has the memory that its calls used,
    /// since trimming a stack takes longer than a short call does, and calls mostly run one after the other.
    untrimmed: Option<Stack>,
    trimmed: Vec<Stack>,
    in_use: usize,
}

impl StackPool {
    fn take(&mut self) -> Result<Stack, NoStack> {
        if self.in_use == MAX_CALLS_IN_PROGRESS {
            return Err(NoStack);
        }
        let idle_stack = self.untrimmed.take().or_else(|| self.trimmed.pop());
        let stack = match idle_stack {
            Some(stack) => stack,
            None => Stack::new(STACK_SIZE).ok_or(NoStack)?,
        };
        self.in_use += 1;
        Ok(stack)
    }

    /// Takes back the stack of a call that ended or was abandoned, which nothing runs on anymore.
    fn give_back(&mut self, stack: Stack) {
        self.in_use -= 1;
        let Some(mut given_back_before) = self.untrimmed.replace(stack) else {
            return;
        };
        if self.idle_stacks() == MAX_IDLE_STACKS {
            return;
        }
        // SAFETY: Nothing runs on an idle stack, and take() hands it to a call that prepares it.
        unsafe { given_back_before.trim(MEMORY_OF_A_TRIMMED_STACK) };
        self.trimmed.push(given_back_before);
    }

    fn idle_stacks(&self) -> usize {
        self.trimmed.len() + usize::from(self.untrimmed.is_some())
    }
}

/// A suspendable call: its stack, and what the store needs to go to it and to come back from it. Its stack and the
/// thread's use it by turns, and the frames of one keep what they borrowed of it while the other runs. So nothing
/// has a reference to a whole call: what uses one has its address, and borrows the fields it needs.
struct Call {
    /// The stack the call runs on, until it goes back to the pool.
    stack: Option<Stack>,
    pool: Rc<RefCell<StackPool>>,
    /// Where the call's stack carries on: its stack pointer when the call last left it.
    stack_pointer: usize,
    /// Where the thread's stack carries on once the call suspends or ends: its stack pointer when it last went to
    /// the call's stack. The host functions the call calls run below it.
    thread_stack_pointer: usize,
    store: *mut Store,
    /// The LibGC heap of the store, or null if it has none. The cells that the call's stack refers to are in it.
    #[cfg(feature = "libgc")]
    heap: *const GCHeap,
    /// The next call in the store's list of running calls, while the call is in that list.
    next_running: *mut Call,
    /// Whether the call waits for what it called on the thread's stack to return.
    waits_for_thread_stack: bool,
    function: FunctionAddress,
    arguments: Vec<Value>,
    argument_slots: Vec<u64>,
    result_slots: Vec<u64>,
    /// The frame and record of the innermost entry into the interpreter on the call's stack, while the store's code
    /// is not on it. They are zeros while the stack has none.
    innermost_entry: (u64, *mut EntryRecord),
    /// Those of the thread's stack, while the store's code is on the call's.
    thread_innermost_entry: (u64, *mut EntryRecord),
    /// The lowest address a frame may reach on the thread's stack, while the store's code is on the call's.
    thread_stack_limit: u64,
    /// The large call images of the call's stack, while the store's code is not on it, and those of the thread's
    /// stack while it is.
    large_images: jit::LargeImages,
    /// What `Store::resume()` has the host function that suspended the call return.
    resumed_with: Option<Result<MarkedValues, Trap>>,
    /// How the call ended, once it has.
    outcome: Option<Result<MarkedValues, Trap>>,
}

/// What follows takes a call by its address. Each needs the call to be live, and says what else it needs.
impl Call {
    /// The stack of a call in progress.
    ///
    /// # Safety
    ///
    /// The call must stay live for as long as the stack is used.
    unsafe fn stack_of<'a>(call: *const Call) -> &'a Stack {
        // SAFETY: The caller keeps the contract.
        let stack = unsafe { (*call).stack.as_ref() };
        stack.expect("a call in progress has its stack")
    }

    /// The lowest address a frame may reach on the call's stack. What it leaves free is for the runtime's own
    /// functions, which get as much there as they get on a thread's stack.
    unsafe fn stack_limit(call: *const Call) -> u64 {
        // SAFETY: The caller keeps the contract.
        let stack = unsafe { Self::stack_of(call) };
        (stack.lowest_address() + STACK_RESERVE) as u64
    }

    /// Checks in debug builds that what calls this runs on the call's stack. The store's code is on the stack of its
    /// current call, and what leaves that stack relies on it.
    unsafe fn debug_assert_runs_on_its_stack(call: *const Call) {
        if cfg!(debug_assertions) {
            let local = 0u8;
            // SAFETY: The caller keeps the contract.
            let stack = unsafe { Self::stack_of(call) };
            let is_on_the_stack = (stack.lowest_address()..stack.top()).contains(&(&raw const local as usize));
            assert!(is_on_the_stack, "the store's code is on the stack of its current call");
        }
    }

    /// Has a walk of the frames on the call's stack go on with the frames of the thread's stack that switched to
    /// it, so that a backtrace taken on the call's stack is whole.
    ///
    /// # Safety
    ///
    /// This must run on the call's stack, first thing after a switch from the thread's stack came to it.
    unsafe fn link_stack_to_thread_stack(call: *mut Call) {
        // SAFETY: The thread's stack waits where the switch that stored its stack pointer left it.
        unsafe {
            let stack = (*call).stack.as_mut().expect("a call in progress has its stack");
            stack.link_to_caller((*call).thread_stack_pointer);
        }
    }

    /// Calls `function` on the thread's stack, and comes back to the call's.
    ///
    /// # Safety
    ///
    /// This must run on the call's stack.
    unsafe fn on_thread_stack<R>(call: *mut Call, function: impl FnOnce() -> R) -> R {
        // SAFETY: The thread's stack waits in run(), and nothing uses it below the stack pointer it left.
        unsafe {
            Self::debug_assert_runs_on_its_stack(call);
            assert!(
                !(*call).waits_for_thread_stack,
                "a call goes to the thread's stack from its own"
            );
            (*call).waits_for_thread_stack = true;
            let result = call_closure_on_stack((*call).thread_stack_pointer, function);
            (*call).waits_for_thread_stack = false;
            result
        }
    }

    /// The words of the call's stack from `stack_pointer` up to its top: the ones in use, where the stack was left
    /// at that stack pointer.
    #[cfg(any(feature = "libgc", test))]
    unsafe fn stack_words_from(call: *const Call, stack_pointer: usize) -> (*const usize, usize) {
        // SAFETY: The caller keeps the contract.
        let stack = unsafe { Self::stack_of(call) };
        // A collection reads the words, so they have to be memory of the stack.
        assert!(
            (stack.lowest_address()..=stack.top()).contains(&stack_pointer)
                && stack_pointer.is_multiple_of(size_of::<usize>()),
            "a call's stack is left at a stack pointer of its own"
        );
        let count = (stack.top() - stack_pointer) / size_of::<usize>();
        (core::ptr::with_exposed_provenance(stack_pointer), count)
    }

    /// The words in use of the stack of a call that is suspended.
    ///
    /// # Safety
    ///
    /// The call must be suspended.
    #[cfg(any(feature = "libgc", test))]
    unsafe fn words_of_suspended_stack(call: *const Call) -> (*const usize, usize) {
        // SAFETY: The switch that suspended the call stored the stack pointer it left its stack at.
        unsafe { Self::stack_words_from(call, (*call).stack_pointer) }
    }

    /// The words in use of the stack of a running call, which waits for what it called on the thread's stack to
    /// return.
    #[cfg(any(feature = "libgc", test))]
    unsafe fn words_of_waiting_stack(call: *const Call) -> (*const usize, usize) {
        // SAFETY: While the call waits, the stack pointer that it left its stack at is where on_thread_stack() had
        //         it kept.
        unsafe {
            // The stack pointer of an earlier wait would leave out the frames the call has made since.
            assert!(
                (*call).waits_for_thread_stack,
                "a running call waits for the thread's stack while that stack is in use"
            );
            let stack_pointer = stack_pointer_left_by_call_on_stack((*call).thread_stack_pointer);
            Self::stack_words_from(call, stack_pointer)
        }
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        if let Some(stack) = self.stack.take() {
            self.pool.borrow_mut().give_back(stack);
        }
    }
}

/// Calls waiting for the thread's stack, starting with the most recently started or resumed call.
#[derive(Default)]
pub(super) struct RunningCalls(*mut Call);

impl RunningCalls {
    #[cfg(feature = "libgc")]
    pub(super) fn trace(&self, visitor: &Visitor, heap: &GCHeap) {
        // SAFETY: Collection runs on the thread's stack, so each call is waiting and its stack is live.
        self.for_each_stack(|words, count| unsafe { visitor.visit_conservatively(heap, words, count) });
    }

    /// Calls `visit` with the words in use of the stack of each running call. This runs on the thread's stack, as a
    /// collection does, so each of those calls waits for what it called there to return.
    #[cfg(any(feature = "libgc", test))]
    fn for_each_stack(&self, mut visit: impl FnMut(*const usize, usize)) {
        let mut call = self.0;
        while !call.is_null() {
            // SAFETY: A call is live while it is in the list.
            let (words, count) = unsafe { Call::words_of_waiting_stack(call) };
            visit(words, count);
            // SAFETY: As above.
            call = unsafe { (*call).next_running };
        }
    }
}

/// What a store knows of its suspendable calls.
pub(super) struct State {
    pool: Rc<RefCell<StackPool>>,
    /// The call whose stack the store's code is on, or null on the thread's stack.
    current: *mut Call,
    /// Whether the host function being called may suspend the call that called it.
    caller_is_suspendable: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            pool: Rc::default(),
            current: std::ptr::null_mut(),
            caller_is_suspendable: false,
        }
    }
}

/// Whether the thread's stack has the room left that host functions get below WebAssembly's own frames on it.
fn thread_stack_has_room_for_host_functions() -> bool {
    let local = 0u8;
    &raw const local as u64 >= interpreter::stack_limit(STACK_RESERVE)
}

impl Store {
    /// Calls the function at `address` so that a host function it calls can suspend it, and returns once the call
    /// ends or is suspended. `slot` must hold no call, and holds this one once it is suspended.
    pub fn invoke_suspendable(
        &mut self,
        address: FunctionAddress,
        arguments: &[Value],
        slot: &SuspendedCallSlot,
    ) -> Result<Progress, NoStack> {
        assert!(
            self.suspension.current.is_null(),
            "a suspendable call starts on the thread's stack"
        );
        assert!(slot.call().is_none(), "a call starts in a slot that holds none");
        if let Err(trap) = self.check_arguments(address, arguments) {
            return Ok(Progress::Finished(Err(trap)));
        }
        // The call's host functions run on the thread's stack from here down, and get the room there that a call
        // which nothing can suspend leaves them: its WebAssembly frames go no lower than this.
        if !thread_stack_has_room_for_host_functions() {
            return Ok(Progress::Finished(Err(Trap::StackExhausted)));
        }

        let stack = self.suspension.pool.borrow_mut().take()?;
        let result_slots = self.function(address).header.result_slots as usize;
        let owner = CallOwner::new(Call {
            stack: Some(stack),
            pool: self.suspension.pool.clone(),
            stack_pointer: 0,
            thread_stack_pointer: 0,
            store: self,
            #[cfg(feature = "libgc")]
            heap: self.heap.gc().map_or(std::ptr::null(), |gc| gc.raw.as_ptr()),
            next_running: std::ptr::null_mut(),
            waits_for_thread_stack: false,
            function: address,
            arguments: arguments.to_vec(),
            argument_slots: Value::operand_slots_of(arguments),
            result_slots: vec![0; result_slots],
            innermost_entry: (0, std::ptr::null_mut()),
            thread_innermost_entry: (0, std::ptr::null_mut()),
            thread_stack_limit: 0,
            large_images: jit::LargeImages::default(),
            resumed_with: None,
            outcome: None,
        });

        let call = owner.as_ptr();
        // SAFETY: The call is live while it has its owner, and nothing has run on its stack since the pool had it.
        unsafe {
            let stack = (*call).stack.as_mut().expect("the call has its stack");
            (*call).stack_pointer = stack.prepare(run_function_of_call, call.cast());
        }
        Ok(self.run(owner, slot))
    }

    /// Carries on with the suspended call in `slot`, and returns once it ends or is suspended again, which leaves it
    /// in the slot. `with` is what the host function that suspended the call returns to it: its results, or what it
    /// traps with or throws. Where the thread's stack has too little room left for the call's host functions, the
    /// call is abandoned and ends with `Trap::StackExhausted`.
    pub fn resume(&mut self, slot: &SuspendedCallSlot, with: Result<MarkedValues, Trap>) -> Progress {
        assert!(
            self.suspension.current.is_null(),
            "a suspended call resumes on the thread's stack"
        );
        let owner = slot.take();
        let call = owner.as_ptr();
        // SAFETY: The call is live while it has its owner.
        let is_of_this_store =
            unsafe { Rc::ptr_eq(&(*call).pool, &self.suspension.pool) && std::ptr::eq((*call).store, self) };
        // The frames on the call's stack refer to the store by its address.
        assert!(
            is_of_this_store,
            "a suspended call resumes in the store it started in, which has stayed where it was"
        );
        if !thread_stack_has_room_for_host_functions() {
            return Progress::Finished(Err(Trap::StackExhausted));
        }
        // SAFETY: As above.
        unsafe { (*call).resumed_with = Some(with) };
        self.run(owner, slot)
    }

    /// Whether the host function that is being called may suspend the call into WebAssembly that called it: one that
    /// code of a suspendable call called, and not code that a host function of that call called in turn.
    pub fn can_suspend(&self) -> bool {
        self.suspension.caller_is_suspendable
    }

    /// The lowest address a frame of the store's code may reach on the stack that code is on.
    pub(super) fn stack_limit_of_this_stack(&self) -> u64 {
        let call = self.suspension.current;
        if call.is_null() {
            return interpreter::stack_limit(STACK_RESERVE);
        }
        // SAFETY: The current call is live for as long as the store's code is on its stack.
        unsafe { Call::stack_limit(call) }
    }

    /// Runs the call of `owner` on its stack until it ends or a host function suspends it, which leaves it in `slot`.
    fn run(&mut self, owner: CallOwner, slot: &SuspendedCallSlot) -> Progress {
        let call = owner.as_ptr();
        // A panic that unwound out of here would drop the owner, and so free the call, while the store lists it as
        // running and has the state it keeps per native stack part of the way between the two stacks.
        // SAFETY: The call is live, and its stack pointer is where its stack starts or was left. Whatever leaves the
        //         call's stack switches back to the stack pointer the switch stores.
        let outcome = abort_on_panic(|| unsafe {
            // The code on the call's stack changes the store while this closure waits in the switch. The compiler
            // allows for that only once the store's address, taken from the reference the closure holds, has gone
            // where it cannot follow.
            self.context.store = (self as *mut Store).cast();
            (*call).next_running = std::mem::replace(&mut self.roots.running_calls.0, call);
            self.go_to_stack_of(call);
            switch_stacks(&raw mut (*call).thread_stack_pointer, &raw const (*call).stack_pointer);
            self.leave_stack_of(call);
            assert!(
                std::ptr::eq(self.roots.running_calls.0, call),
                "the call that stops running is the one that started running last"
            );
            self.roots.running_calls.0 = (*call).next_running;
            (*call).outcome.take()
        });

        match outcome {
            Some(outcome) => {
                assert!(slot.call().is_none(), "a slot holds one call");
                Progress::Finished(outcome)
            }
            None => {
                slot.put(owner);
                Progress::Suspended
            }
        }
    }

    /// Suspends the call whose stack this runs on, and returns what `resume()` resumes it with.
    pub(super) fn suspend(&mut self) -> Result<MarkedValues, Trap> {
        let call = self.suspension.current;
        if call.is_null() {
            return Err(Trap::Host(CANNOT_SUSPEND.to_string()));
        }
        // As in run(): the thread's stack changes the store while this frame and its callers wait in the switch.
        self.context.store = (self as *mut Store).cast();
        // SAFETY: The thread's stack is where run() left it, and run() only switches back with something to resume
        //         the call with.
        unsafe {
            Call::debug_assert_runs_on_its_stack(call);
            switch_stacks(&raw mut (*call).stack_pointer, &raw const (*call).thread_stack_pointer);
            Call::link_stack_to_thread_stack(call);
            (*call).resumed_with.take().expect("a call resumes with something")
        }
    }

    /// Calls a host function, which is what `function` does, on the thread's own stack. The host function may suspend
    /// the call whose stack this is called on, if it is called on one.
    pub(super) fn host_function_on_thread_stack<R>(&mut self, function: impl FnOnce(&mut Store) -> R) -> R {
        let caller_is_suspendable = !self.suspension.current.is_null();
        self.on_thread_stack_with(caller_is_suspendable, function)
    }

    /// Runs `function` on the thread's own stack, for what the embedder does when the store calls it outside of a
    /// host function. It may suspend nothing.
    pub(super) fn embedder_on_thread_stack<R>(&mut self, function: impl FnOnce(&mut Store) -> R) -> R {
        self.on_thread_stack_with(false, function)
    }

    /// Runs `function` on the thread's own stack, with the store's state that stack's, and returns on the stack this
    /// was called on. `caller_is_suspendable` is whether the function may suspend the call this is called on.
    fn on_thread_stack_with<R>(&mut self, caller_is_suspendable: bool, function: impl FnOnce(&mut Store) -> R) -> R {
        let call = self.suspension.current;
        let caller_was_suspendable =
            std::mem::replace(&mut self.suspension.caller_is_suspendable, caller_is_suspendable);
        let result = if call.is_null() {
            function(self)
        } else {
            // SAFETY: The call is live while its stack runs this.
            unsafe {
                self.leave_stack_of(call);
                let result = Call::on_thread_stack(call, || function(self));
                self.go_to_stack_of(call);
                result
            }
        };
        self.suspension.caller_is_suspendable = caller_was_suspendable;
        result
    }

    /// Runs `function`, which calls LibGC, on the thread's own stack. LibGC may collect garbage then, and it looks
    /// for the thread's frames from the stack it is on. The store's state stays that of the stack this is called on,
    /// since LibGC runs none of the store's code.
    pub(super) fn libgc_on_thread_stack<R>(&self, function: impl FnOnce() -> R) -> R {
        let call = self.suspension.current;
        if call.is_null() {
            return function();
        }
        // SAFETY: The call is live while its stack runs this.
        unsafe { Call::on_thread_stack(call, function) }
    }

    /// Makes the state the store keeps per native stack that of the stack of `call`, which the store's code is
    /// about to run on, and keeps that of the thread's stack in the call.
    ///
    /// # Safety
    ///
    /// The call must be live, and the store's code on the thread's stack.
    unsafe fn go_to_stack_of(&mut self, call: *mut Call) {
        let context = &mut *self.context;

        // SAFETY: The caller keeps the contract.
        unsafe {
            // The entries into the interpreter on each stack are a chain of their own, so that leaving one of them
            // never makes an entry on another stack the innermost.
            (*call).thread_innermost_entry = (context.entry_fp, context.entry_record);
            (context.entry_fp, context.entry_record) = (*call).innermost_entry;

            (*call).thread_stack_limit = self.context.stack_limit.load(Ordering::Relaxed);
            self.set_stack_limit(Call::stack_limit(call));

            jit::swap_large_images(&mut (*call).large_images);
        }
        self.suspension.current = call;
    }

    /// Makes the state the store keeps per native stack that of the thread's stack again, and keeps that of the
    /// stack of `call` in the call.
    ///
    /// # Safety
    ///
    /// The call must be live, and the one whose stack the store's code was last on.
    unsafe fn leave_stack_of(&mut self, call: *mut Call) {
        let context = &mut *self.context;

        // SAFETY: The caller keeps the contract.
        unsafe {
            (*call).innermost_entry = (context.entry_fp, context.entry_record);
            (context.entry_fp, context.entry_record) = (*call).thread_innermost_entry;

            self.set_stack_limit((*call).thread_stack_limit);

            jit::swap_large_images(&mut (*call).large_images);
        }
        self.suspension.current = std::ptr::null_mut();
    }

    /// Runs the function of `call` on the stack this is called on, which is the call's.
    ///
    /// # Safety
    ///
    /// The call must be live, and the one whose stack this runs on.
    unsafe fn run_function_of(&mut self, call: *mut Call) -> Result<MarkedValues, Trap> {
        // SAFETY: The caller keeps the contract. The function lives in a cell of the heap, not in the store.
        let (address, function) = unsafe { ((*call).function, (*call).function.get()) };
        // SAFETY: The arguments and slots are the call's, which nothing else uses while it is in progress.
        let (arguments, argument_slots, result_slots) =
            unsafe { (&(*call).arguments, &(*call).argument_slots, &mut (*call).result_slots) };
        if let FunctionKind::Host(_) = function.kind {
            return self.call_host(address, arguments);
        }
        self.invoke_slots(address, argument_slots, result_slots)?;
        let types = &function.ty.results;
        Ok(MarkedValues::from_operand_slots(self, types, result_slots))
    }
}

/// The entry of a suspendable call's stack: runs the call's function, and leaves the stack for good.
unsafe extern "C" fn run_function_of_call(call: *mut c_void) -> ! {
    let call = call.cast::<Call>();
    // SAFETY: run() switches here with the live call that the stack is prepared with, and its store.
    unsafe {
        Call::link_stack_to_thread_stack(call);
        let store = &mut *(*call).store;
        (*call).outcome = Some(store.run_function_of(call));
        switch_stacks(&raw mut (*call).stack_pointer, &raw const (*call).thread_stack_pointer);
    }
    unreachable!("nothing switches to the stack of a call that ended")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abi::{FUNCTION_KIND_COMPILED, STACK_LIMIT_INTERRUPTED};
    use crate::runtime::{
        ExternValue, HostCallback, HostFunction, HostOutcome, InstanceAddress, MemoryAddress, TagAddress,
    };
    use crate::types::{FuncType, ValType};
    use ak::waiter_list::{AsyncWaiter, WaitWord, atomic_wait_async};
    use std::cell::Cell;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, AtomicUsize};

    #[derive(Clone, Copy, Debug)]
    enum Tier {
        Interpreted,
        Compiled,
        /// The functions with these names run compiled, and the others stay in the interpreter.
        CompiledOnly(&'static [&'static str]),
    }

    /// The tiers that code runs in on this machine.
    fn tiers() -> Vec<Tier> {
        if jit::enabled() {
            vec![Tier::Interpreted, Tier::Compiled]
        } else {
            vec![Tier::Interpreted]
        }
    }

    /// A host function that says what a call of it comes to, which a closure alone cannot.
    struct Host<F>(F);

    impl<F: Fn(&mut Store, &[Value]) -> Result<HostOutcome, Trap>> HostFunction for Host<F> {
        fn call(&self, store: &mut Store, arguments: &[Value]) -> Result<HostOutcome, Trap> {
            (self.0)(store, arguments)
        }
    }

    /// What each call of a host function that suspends its caller got, and whether the store let it suspend.
    type Suspensions = Rc<RefCell<Vec<(Vec<i32>, bool)>>>;

    /// What the host function `plain` does with its argument. It may be called again while it runs.
    type Plain = Rc<RefCell<Rc<dyn Fn(&mut Store, i32) -> i32>>>;

    /// tests/fixtures/suspension.wat in a store of its own.
    struct Fixture {
        /// A suspended call refers to its store by address, so the store stays where it is.
        store: Box<Store>,
        instance: InstanceAddress,
        error: TagAddress,
        suspensions: Suspensions,
        suspend_function: FunctionAddress,
        /// What `suspend_function` calls.
        suspend: HostCallback,
        plain_function: FunctionAddress,
        plain: Plain,
    }

    impl Fixture {
        fn new(tier: Tier) -> Self {
            let mut store = Box::new(Store::new());
            if let Tier::Interpreted = tier {
                store.disable_jit();
            }
            let function_type = |parameters: usize| FuncType {
                params: vec![ValType::I32; parameters],
                results: vec![ValType::I32],
            };
            let error = store.allocate_tag(FuncType {
                params: vec![ValType::I32],
                results: vec![],
            });

            let suspensions = Suspensions::default();
            let suspend = || {
                let suspensions = suspensions.clone();
                Rc::new(Host(move |store: &mut Store, arguments: &[Value]| {
                    let arguments = arguments.iter().map(i32_of).collect();
                    suspensions.borrow_mut().push((arguments, store.can_suspend()));
                    Ok(HostOutcome::Suspend)
                }))
            };
            let suspend_host: HostCallback = suspend();
            let suspend_function = store.allocate_host_function(function_type(1), suspend_host.clone());
            let suspend_with_many = store.allocate_host_function(function_type(10), suspend());
            let suspend_with_wide = store.allocate_host_function(function_type(33), suspend());

            let plain: Plain = Rc::new(RefCell::new(Rc::new(|_, value| value)));
            let plain_in_host = plain.clone();
            let plain_function = store.allocate_host_function(
                function_type(1),
                Rc::new(move |store: &mut Store, arguments: &[Value]| {
                    let plain = plain_in_host.borrow().clone();
                    Ok(MarkedValues::without_references(&[Value::I32(plain(
                        store,
                        i32_of(&arguments[0]),
                    ))]))
                }),
            );

            let bytes = include_bytes!("../../tests/fixtures/suspension.wasm");
            let module = Arc::new(crate::compile(bytes).expect("the module is valid"));
            let imports = [
                ExternValue::Tag(error),
                ExternValue::Function(suspend_function),
                ExternValue::Function(plain_function),
                ExternValue::Function(suspend_with_many),
                ExternValue::Function(suspend_with_wide),
            ];
            let instance = store.instantiate(module, &imports).expect("the module instantiates");

            for function in store.instance(instance).functions.clone() {
                let exports = &store.instance(instance).exports;
                let runs_compiled = match tier {
                    Tier::Interpreted => continue,
                    Tier::Compiled => true,
                    Tier::CompiledOnly(names) => names
                        .iter()
                        .any(|name| exports.get(*name) == Some(&ExternValue::Function(function))),
                };
                // SAFETY: The function is one of a live instance, here and below.
                if let FunctionKind::Host(_) = unsafe { function.get() }.kind {
                    continue;
                }
                if !runs_compiled {
                    // The function never asks for its compile.
                    unsafe { function.get_mut() }.header.tier_up_budget = u32::MAX;
                    continue;
                }
                assert_eq!(
                    jit::compile_function(&mut store, function, jit::Compile::Now),
                    jit::CompileState::Compiled
                );
                assert_eq!(unsafe { function.get() }.header.kind, FUNCTION_KIND_COMPILED);
            }

            Self {
                store,
                instance,
                error,
                suspensions,
                suspend_function,
                suspend: suspend_host,
                plain_function,
                plain,
            }
        }

        fn runs_compiled(&self, name: &str) -> bool {
            // SAFETY: The function is one of a live instance.
            unsafe { self.function(name).get() }.header.kind == FUNCTION_KIND_COMPILED
        }

        fn function(&self, name: &str) -> FunctionAddress {
            match self.store.instance(self.instance).export(name) {
                Some(ExternValue::Function(function)) => function,
                _ => panic!("no function {name}"),
            }
        }

        /// Starts a suspendable call of the function `name`.
        fn start(&mut self, name: &str, arguments: &[i32]) -> ProgressInOwnSlot {
            let function = self.function(name);
            let arguments: Vec<Value> = arguments.iter().map(|&argument| Value::I32(argument)).collect();
            start_in_own_slot(&mut self.store, function, &arguments).expect("the store has a stack for the call")
        }

        fn resume(&mut self, call: SuspendedCallSlot, value: i32) -> ProgressInOwnSlot {
            resume_in_slot(&mut self.store, call, returned(value))
        }

        /// Calls the function `name` as a call that nothing can suspend.
        fn call(&mut self, name: &str, arguments: &[i32]) -> Result<MarkedValues, Trap> {
            let function = self.function(name);
            let arguments: Vec<Value> = arguments.iter().map(|&argument| Value::I32(argument)).collect();
            self.store.invoke(function, &arguments)
        }

        /// What the host functions that suspend their caller got since this was last asked.
        fn take_suspensions(&self) -> Vec<(Vec<i32>, bool)> {
            self.suspensions.take()
        }

        fn stacks_in_use(&self) -> usize {
            self.store.suspension.pool.borrow().in_use
        }

        fn idle_stacks(&self) -> usize {
            self.store.suspension.pool.borrow().idle_stacks()
        }
    }

    fn i32_of(value: &Value) -> i32 {
        match value {
            Value::I32(value) => *value,
            other => panic!("{other:?} is no i32"),
        }
    }

    /// What a call that returns `value` comes to.
    #[expect(clippy::unnecessary_wraps, reason = "the tests compare this with what calls came to")]
    fn returned(value: i32) -> Result<MarkedValues, Trap> {
        Ok(MarkedValues::without_references(&[Value::I32(value)]))
    }

    /// How far a call got, with its slot while it is suspended. Each call that a test starts has a slot of its own.
    enum ProgressInOwnSlot {
        Finished(Result<MarkedValues, Trap>),
        Suspended(SuspendedCallSlot),
    }

    fn start_in_own_slot(
        store: &mut Store,
        function: FunctionAddress,
        arguments: &[Value],
    ) -> Result<ProgressInOwnSlot, NoStack> {
        let slot = SuspendedCallSlot::default();
        let progress = store.invoke_suspendable(function, arguments, &slot)?;
        Ok(with_its_slot(progress, slot))
    }

    fn resume_in_slot(
        store: &mut Store,
        slot: SuspendedCallSlot,
        with: Result<MarkedValues, Trap>,
    ) -> ProgressInOwnSlot {
        let progress = store.resume(&slot, with);
        with_its_slot(progress, slot)
    }

    fn with_its_slot(progress: Progress, slot: SuspendedCallSlot) -> ProgressInOwnSlot {
        match progress {
            Progress::Finished(outcome) => {
                assert!(slot.call().is_none(), "the slot of a call that ended holds none");
                ProgressInOwnSlot::Finished(outcome)
            }
            Progress::Suspended => {
                assert!(slot.call().is_some(), "a suspended call is in its slot");
                ProgressInOwnSlot::Suspended(slot)
            }
        }
    }

    fn call_in(slot: &SuspendedCallSlot) -> *mut Call {
        slot.call().expect("the slot holds a suspended call")
    }

    fn suspended(progress: ProgressInOwnSlot) -> SuspendedCallSlot {
        match progress {
            ProgressInOwnSlot::Suspended(call) => call,
            ProgressInOwnSlot::Finished(outcome) => panic!("the call ended with {outcome:?}"),
        }
    }

    fn finished(progress: ProgressInOwnSlot) -> Result<MarkedValues, Trap> {
        match progress {
            ProgressInOwnSlot::Finished(outcome) => outcome,
            ProgressInOwnSlot::Suspended(_) => panic!("the call was suspended"),
        }
    }

    #[test]
    fn a_suspended_call_carries_on_with_what_it_is_resumed_with() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);

            let call = suspended(fixture.start("once", &[5]));
            assert_eq!(fixture.take_suspensions(), [(vec![5], true)], "{tier:?}");

            assert_eq!(finished(fixture.resume(call, 41)), returned(42), "{tier:?}");
        }
    }

    #[test]
    fn a_call_can_be_suspended_more_than_once() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);

            let mut call = suspended(fixture.start("sum", &[3]));
            call = suspended(fixture.resume(call, 10));
            call = suspended(fixture.resume(call, 20));
            assert_eq!(finished(fixture.resume(call, 30)), returned(60), "{tier:?}");

            let arguments: Vec<_> = fixture
                .take_suspensions()
                .into_iter()
                .map(|(arguments, _)| arguments)
                .collect();
            assert_eq!(arguments, [[3], [2], [1]], "{tier:?}");
        }
    }

    #[test]
    fn a_call_that_nothing_suspends_ends_at_once() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);

            assert_eq!(finished(fixture.start("double", &[21])), returned(42), "{tier:?}");
            assert_eq!(fixture.stacks_in_use(), 0, "{tier:?}");
        }
    }

    #[test]
    fn a_host_function_called_as_a_suspendable_call_can_suspend_it() {
        let mut fixture = Fixture::new(Tier::Interpreted);
        let suspend = fixture.suspend_function;

        let progress = start_in_own_slot(&mut fixture.store, suspend, &[Value::I32(7)]).unwrap();
        let call = suspended(progress);
        assert_eq!(fixture.take_suspensions(), [(vec![7], true)]);

        assert_eq!(finished(fixture.resume(call, 9)), returned(9));
    }

    #[test]
    fn a_host_function_called_as_a_suspendable_call_can_return() {
        let mut fixture = Fixture::new(Tier::Interpreted);
        let plain = fixture.plain_function;
        *fixture.plain.borrow_mut() = Rc::new(|store, value| value + i32::from(store.can_suspend()));

        let progress = start_in_own_slot(&mut fixture.store, plain, &[Value::I32(4)]).unwrap();

        assert_eq!(finished(progress), returned(5));
        assert_eq!(fixture.stacks_in_use(), 0);
    }

    #[test]
    fn suspended_calls_resume_in_any_order() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);

            let first = suspended(fixture.start("remember", &[0, 11]));
            let second = suspended(fixture.start("remember", &[4, 22]));
            let third = suspended(fixture.start("remember", &[8, 33]));
            assert_eq!(fixture.stacks_in_use(), 3, "{tier:?}");

            assert_eq!(finished(fixture.resume(second, 0)), returned(22), "{tier:?}");
            assert_eq!(finished(fixture.resume(third, 0)), returned(33), "{tier:?}");
            assert_eq!(finished(fixture.resume(first, 0)), returned(11), "{tier:?}");
            assert_eq!(fixture.stacks_in_use(), 0, "{tier:?}");
        }
    }

    #[test]
    fn a_call_suspended_below_many_frames_carries_on_through_all_of_them() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);

            let call = suspended(fixture.start("deep", &[2000]));

            assert_eq!(finished(fixture.resume(call, 5)), returned(2005), "{tier:?}");
        }
    }

    #[test]
    fn a_host_function_with_more_arguments_than_a_host_call_keeps_on_the_stack_suspends_its_caller() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);

            // The vector that holds the arguments is gone by the time the call is suspended. Only an allocator that
            // counts could show that here.
            let call = suspended(fixture.start("suspend_with_many", &[]));
            assert_eq!(fixture.take_suspensions(), [((1..=10).collect(), true)], "{tier:?}");

            assert_eq!(finished(fixture.resume(call, 7)), returned(7), "{tier:?}");
        }
    }

    #[test]
    fn an_exception_a_call_is_resumed_with_is_thrown_where_the_call_was_suspended() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);
            let exception = fixture.store.allocate_exception(fixture.error, &[7]);

            let caught = suspended(fixture.start("catch", &[]));
            let outcome = resume_in_slot(&mut fixture.store, caught, Err(Trap::UncaughtException(exception)));
            assert_eq!(finished(outcome), returned(7), "{tier:?}");

            let uncaught = suspended(fixture.start("once", &[0]));
            let outcome = resume_in_slot(&mut fixture.store, uncaught, Err(Trap::UncaughtException(exception)));
            assert_eq!(finished(outcome), Err(Trap::UncaughtException(exception)), "{tier:?}");
        }
    }

    #[test]
    fn a_trap_a_call_is_resumed_with_ends_the_call() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);

            let call = suspended(fixture.start("once", &[0]));
            let outcome = resume_in_slot(&mut fixture.store, call, Err(Trap::Host("refused".to_string())));

            assert_eq!(finished(outcome), Err(Trap::Host("refused".to_string())), "{tier:?}");
        }
    }

    #[test]
    fn results_a_call_is_resumed_with_must_match_the_type_of_the_host_function() {
        let mut fixture = Fixture::new(Tier::Interpreted);

        let call = suspended(fixture.start("once", &[0]));
        let outcome = resume_in_slot(
            &mut fixture.store,
            call,
            Ok(MarkedValues::without_references(&[Value::I64(1)])),
        );

        let mismatch = "a host function returned results that do not match its type";
        assert_eq!(finished(outcome), Err(Trap::Host(mismatch.to_string())));
    }

    #[test]
    fn a_host_function_cannot_suspend_a_call_that_is_not_suspendable() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);

            let outcome = fixture.call("once", &[1]);

            assert_eq!(outcome, Err(Trap::Host(CANNOT_SUSPEND.to_string())), "{tier:?}");
            assert_eq!(fixture.take_suspensions(), [(vec![1], false)], "{tier:?}");
        }
    }

    #[test]
    fn a_host_function_cannot_suspend_the_call_that_called_its_caller() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);
            let once = fixture.function("once");
            // Whether `plain` may suspend its caller before and after the call it makes, and what that call came to.
            let seen = Rc::new(RefCell::new(None));
            let seen_in_host = seen.clone();
            *fixture.plain.borrow_mut() = Rc::new(move |store, value| {
                let before = store.can_suspend();
                let outcome = store.invoke(once, &[Value::I32(value)]);
                *seen_in_host.borrow_mut() = Some((before, outcome, store.can_suspend()));
                -1
            });

            assert_eq!(finished(fixture.start("call_plain", &[3])), returned(-1), "{tier:?}");

            let cannot_suspend = Err(Trap::Host(CANNOT_SUSPEND.to_string()));
            assert_eq!(seen.take(), Some((true, cannot_suspend, true)), "{tier:?}");
            assert_eq!(fixture.take_suspensions(), [(vec![3], false)], "{tier:?}");
        }
    }

    #[test]
    fn a_call_that_traps_once_it_is_resumed_leaves_the_store_as_it_was() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);

            let call = suspended(fixture.start("trap_after_resuming", &[]));
            assert_eq!(finished(fixture.resume(call, 0)), Err(Trap::Unreachable), "{tier:?}");

            assert!(fixture.store.context.entry_record.is_null(), "{tier:?}");
            assert_eq!(fixture.stacks_in_use(), 0, "{tier:?}");
            assert_eq!(fixture.call("double", &[4]), returned(8), "{tier:?}");
            let call = suspended(fixture.start("once", &[1]));
            assert_eq!(finished(fixture.resume(call, 1)), returned(2), "{tier:?}");
        }
    }

    #[test]
    fn a_memory_fault_on_the_stack_of_a_call_ends_the_call_with_a_trap() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);

            let call = suspended(fixture.start("fault_after_resuming", &[]));
            assert_eq!(
                finished(fixture.resume(call, 0)),
                Err(Trap::MemoryOutOfBounds),
                "{tier:?}"
            );

            assert_eq!(fixture.stacks_in_use(), 0, "{tier:?}");
            assert_eq!(fixture.call("double", &[4]), returned(8), "{tier:?}");
        }
    }

    #[test]
    fn a_call_that_recurses_forever_exhausts_the_stack_it_is_on() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);

            assert_eq!(
                finished(fixture.start("recurse_forever", &[])),
                Err(Trap::StackExhausted),
                "{tier:?}"
            );
            assert_eq!(
                fixture.call("recurse_forever", &[]),
                Err(Trap::StackExhausted),
                "{tier:?}"
            );
        }
    }

    #[test]
    fn a_call_from_a_host_function_recurses_as_far_as_the_stack_of_the_thread_goes() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);
            let call_plain = fixture.function("call_plain");
            let descend = fixture.function("descend");
            let recurse_forever = fixture.function("recurse_forever");
            // What a call that goes 100 calls deep and one that never ends came to on the thread's stack.
            let outcomes = Rc::new(RefCell::new(None));
            let outcomes_in_host = outcomes.clone();
            let started = Rc::new(RefCell::new(None));
            let started_in_host = started.clone();
            *fixture.plain.borrow_mut() = Rc::new(move |store, value| {
                if value == 0 {
                    let descended = store.invoke(descend, &[Value::I32(100)]);
                    let recursed = store.invoke(recurse_forever, &[]);
                    *outcomes_in_host.borrow_mut() = Some((descended, recursed));
                    return 0;
                }
                *started_in_host.borrow_mut() = Some(start_in_own_slot(store, call_plain, &[Value::I32(0)]));
                0
            });

            // A plain call is in progress on the thread's stack, so the calls above set no limit of their own: they
            // run with the one that leaving the call's stack put back.
            assert_eq!(fixture.call("call_plain", &[1]), returned(0), "{tier:?}");

            let started = started.take().expect("the host function ran");
            assert_eq!(
                finished(started.expect("the store has a stack")),
                returned(0),
                "{tier:?}"
            );
            assert_eq!(
                outcomes.take(),
                Some((returned(100), Err(Trap::StackExhausted))),
                "{tier:?}"
            );
        }
    }

    /// Whether `address` is in the part of this thread's own stack below `frame`, which is the address of a local
    /// of a function that is on it.
    fn is_below_on_the_stack_of_the_thread(address: usize, frame: usize) -> bool {
        let lowest = ak::stack::lowest_address_of_this_thread().expect("the thread knows where its stack is");
        (lowest..frame).contains(&address)
    }

    #[test]
    fn a_host_function_runs_on_the_stack_of_the_thread() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);
            // Where a local of `plain` is.
            let seen = Rc::new(Cell::new(None));
            let seen_in_host = seen.clone();
            *fixture.plain.borrow_mut() = Rc::new(move |_, value| {
                let local = 0u8;
                seen_in_host.set(Some(&raw const local as usize));
                value
            });
            let local = 0u8;

            assert_eq!(finished(fixture.start("call_plain", &[1])), returned(1), "{tier:?}");

            let address = seen.get().expect("the host function ran");
            assert!(
                is_below_on_the_stack_of_the_thread(address, &raw const local as usize),
                "{tier:?}"
            );
        }
    }

    #[test]
    fn the_embedder_hears_that_a_memory_grew_on_the_stack_of_the_thread() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);
            // A call that nothing can suspend leaves the limit of the thread's stack in the store.
            assert_eq!(fixture.call("double", &[1]), returned(2), "{tier:?}");
            let limit_word = fixture.store.stack_limit_word();
            // SAFETY: The word is the store's, which outlives the callback.
            let limit = move || unsafe { (*limit_word).load(Ordering::Relaxed) };
            let limit_of_the_thread = limit();
            // Where a local of the callback is, and the limit that the store had then.
            let seen = Rc::new(Cell::new(None));
            let seen_in_callback = seen.clone();
            fixture.store.memory_grow_callback = Some(Rc::new(move |_| {
                let local = 0u8;
                seen_in_callback.set(Some((&raw const local as usize, limit())));
            }));
            let local = 0u8;

            let call = suspended(fixture.start("grow", &[1]));

            // The memory had one page.
            assert_eq!(fixture.take_suspensions(), [(vec![1], true)], "{tier:?}");
            let (address, limit_in_the_callback) = seen.get().expect("the embedder heard of it");
            assert!(
                is_below_on_the_stack_of_the_thread(address, &raw const local as usize),
                "{tier:?}"
            );
            assert_eq!(limit_in_the_callback, limit_of_the_thread, "{tier:?}");
            // SAFETY: The call is live while the test has it.
            let limit_of_the_call = unsafe { Call::stack_limit(call_in(&call)) };
            assert_ne!(limit_of_the_thread, limit_of_the_call, "{tier:?}");
            assert_eq!(finished(fixture.resume(call, 3)), returned(3), "{tier:?}");
        }
    }

    fn shared_memory(fixture: &Fixture) -> MemoryAddress {
        match fixture.store.instance(fixture.instance).export("shared") {
            Some(ExternValue::Memory(memory)) => memory,
            _ => panic!("no memory shared"),
        }
    }

    #[test]
    fn a_notify_wakes_a_waiter_that_does_not_block_on_the_stack_of_the_thread() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);
            let first_byte = fixture.store.memory(shared_memory(&fixture)).bytes().as_ptr();
            // SAFETY: The memory has a page, which starts where a word can.
            let word = unsafe { &*first_byte.cast::<AtomicU32>() };
            // Where a local of what the notify calls is.
            let seen = Arc::new(AtomicUsize::new(0));
            let seen_in_completion = seen.clone();
            let waiter = AsyncWaiter::new(move |_| {
                let local = 0u8;
                seen_in_completion.store(&raw const local as usize, Ordering::Relaxed);
            });
            assert_eq!(
                atomic_wait_async(WaitWord::Word32(word), 0, false, &waiter),
                None,
                "{tier:?}"
            );
            let local = 0u8;

            let call = suspended(fixture.start("notify", &[0]));

            // The notify woke the one waiter.
            assert_eq!(fixture.take_suspensions(), [(vec![1], true)], "{tier:?}");
            assert!(
                is_below_on_the_stack_of_the_thread(seen.load(Ordering::Relaxed), &raw const local as usize),
                "{tier:?}"
            );
            assert_eq!(finished(fixture.resume(call, 3)), returned(3), "{tier:?}");
        }
    }

    #[test]
    fn a_suspendable_call_grows_a_shared_memory() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);

            let call = suspended(fixture.start("grow_shared", &[1]));

            // The memory had one page.
            assert_eq!(fixture.take_suspensions(), [(vec![1], true)], "{tier:?}");
            assert_eq!(fixture.store.memory(shared_memory(&fixture)).pages(), 2, "{tier:?}");
            assert_eq!(finished(fixture.resume(call, 3)), returned(3), "{tier:?}");
        }
    }

    /// Calls `function` where the thread's stack has less room left than host functions get.
    #[inline(never)]
    fn with_little_room_on_the_stack_of_the_thread<F: FnOnce() -> R, R>(function: F) -> R {
        // What takes up the room: a frame of this size for each call.
        let frame = std::hint::black_box([0u8; 4096]);
        let result = if thread_stack_has_room_for_host_functions() {
            with_little_room_on_the_stack_of_the_thread(function)
        } else {
            function()
        };
        std::hint::black_box(frame);
        result
    }

    #[test]
    fn a_call_neither_starts_nor_resumes_where_the_stack_of_the_thread_has_no_room_for_host_functions() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);
            let once = fixture.function("once");
            let parked = suspended(fixture.start("once", &[5]));
            assert_eq!(fixture.take_suspensions(), [(vec![5], true)], "{tier:?}");

            let (started, resumed, called) = with_little_room_on_the_stack_of_the_thread(|| {
                let started = start_in_own_slot(&mut fixture.store, once, &[Value::I32(5)]);
                let resumed = resume_in_slot(&mut fixture.store, parked, returned(41));
                (started, resumed, fixture.call("double", &[1]))
            });

            let started = started.expect("the call ends before it takes a stack");
            assert_eq!(finished(started), Err(Trap::StackExhausted), "{tier:?}");
            assert_eq!(finished(resumed), Err(Trap::StackExhausted), "{tier:?}");
            // A call that nothing can suspend has no room for its own frames there.
            assert_eq!(called, Err(Trap::StackExhausted), "{tier:?}");
            assert!(fixture.take_suspensions().is_empty(), "{tier:?}");
            assert_eq!(fixture.stacks_in_use(), 0, "{tier:?}");
        }
    }

    #[test]
    fn a_suspendable_call_throws_and_catches_exceptions() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);

            let call = suspended(fixture.start("throw_and_catch", &[6]));
            assert_eq!(fixture.take_suspensions(), [(vec![6], true)], "{tier:?}");

            assert_eq!(finished(fixture.resume(call, 1)), returned(1), "{tier:?}");
        }
    }

    #[test]
    fn a_suspended_call_that_is_dropped_gives_its_stack_back() {
        let mut fixture = Fixture::new(Tier::Interpreted);

        let call = suspended(fixture.start("deep", &[100]));
        assert_eq!((fixture.stacks_in_use(), fixture.idle_stacks()), (1, 0));
        drop(call);
        assert_eq!((fixture.stacks_in_use(), fixture.idle_stacks()), (0, 1));

        // The next call runs on the stack that the dropped one left its frames on.
        let call = suspended(fixture.start("once", &[5]));
        assert_eq!((fixture.stacks_in_use(), fixture.idle_stacks()), (1, 0));
        assert_eq!(finished(fixture.resume(call, 41)), returned(42));
        assert_eq!(fixture.call("double", &[4]), returned(8));
    }

    #[test]
    fn a_suspended_call_that_is_abandoned_gives_its_stack_back() {
        let mut fixture = Fixture::new(Tier::Interpreted);

        let call = suspended(fixture.start("deep", &[100]));
        assert_eq!((fixture.stacks_in_use(), fixture.idle_stacks()), (1, 0));
        call.abandon();
        assert_eq!((fixture.stacks_in_use(), fixture.idle_stacks()), (0, 1));

        // The slot holds no call, which leaves nothing for abandoning it again or dropping it to do.
        call.abandon();
        drop(call);
        assert_eq!((fixture.stacks_in_use(), fixture.idle_stacks()), (0, 1));
    }

    #[test]
    fn an_idle_stack_has_the_memory_its_call_used_until_another_is_given_back() {
        let mut fixture = Fixture::new(Tier::Interpreted);
        let call = suspended(fixture.start("deep", &[2000]));
        let other_call = suspended(fixture.start("once", &[0]));
        // The call left its registers where its stack pointer is, which is further down than a trimmed stack keeps.
        // SAFETY: The call is live while the test has it.
        let (stack_pointer, top) = unsafe { ((*call_in(&call)).stack_pointer, Call::stack_of(call_in(&call)).top()) };
        assert!(top - stack_pointer > 2 * MEMORY_OF_A_TRIMMED_STACK);
        // SAFETY: The words are memory of the stack, which the store keeps once the call is gone.
        let has_registers = || unsafe {
            #[cfg(windows)]
            if !is_memory(stack_pointer) {
                return false;
            }
            let registers = ak::slice_from_raw_parts(stack_pointer as *const usize, 32);
            registers.iter().any(|register| *register != 0)
        };

        drop(call);
        assert_eq!(fixture.idle_stacks(), 1);
        assert!(has_registers());

        drop(other_call);
        assert_eq!(fixture.idle_stacks(), 2);
        assert!(!has_registers());
    }

    #[cfg(windows)]
    fn is_memory(address: usize) -> bool {
        #[repr(C)]
        struct MemoryBasicInformation {
            _base_address: usize,
            _allocation_base: usize,
            _allocation_protect: u32,
            _partition_id: u16,
            _region_size: usize,
            state: u32,
            _protect: u32,
            _kind: u32,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn VirtualQuery(address: usize, information: *mut MemoryBasicInformation, length: usize) -> usize;
        }
        const MEM_COMMIT: u32 = 0x1000;
        let mut information = core::mem::MaybeUninit::<MemoryBasicInformation>::uninit();
        unsafe {
            let written = VirtualQuery(address, information.as_mut_ptr(), size_of::<MemoryBasicInformation>());
            written != 0 && information.assume_init().state == MEM_COMMIT
        }
    }

    #[test]
    fn a_call_takes_the_stack_that_was_given_back_last() {
        let mut fixture = Fixture::new(Tier::Interpreted);
        // SAFETY: Each call is live while the test has it.
        let top_of_stack = |call: &SuspendedCallSlot| unsafe { Call::stack_of(call_in(call)).top() };
        let first = suspended(fixture.start("once", &[0]));
        let second = suspended(fixture.start("once", &[0]));
        let (top_of_first, top_of_second) = (top_of_stack(&first), top_of_stack(&second));
        drop(first);
        drop(second);

        let call = suspended(fixture.start("once", &[0]));
        assert_eq!(top_of_stack(&call), top_of_second);
        let next_call = suspended(fixture.start("once", &[0]));
        assert_eq!(top_of_stack(&next_call), top_of_first);
    }

    #[test]
    fn a_suspendable_call_with_arguments_that_do_not_match_its_function_ends_at_once() {
        let mut fixture = Fixture::new(Tier::Interpreted);
        let once = fixture.function("once");

        let progress = start_in_own_slot(&mut fixture.store, once, &[Value::I64(1)]).unwrap();

        let mismatch = "the arguments do not match the function's type";
        assert_eq!(finished(progress), Err(Trap::Host(mismatch.to_string())));
        assert_eq!((fixture.stacks_in_use(), fixture.idle_stacks()), (0, 0));
        assert!(fixture.take_suspensions().is_empty());
    }

    #[test]
    fn a_store_keeps_only_so_many_idle_stacks() {
        let mut fixture = Fixture::new(Tier::Interpreted);

        let calls: Vec<_> = (0..MAX_IDLE_STACKS + 2)
            .map(|_| suspended(fixture.start("once", &[0])))
            .collect();
        drop(calls);

        assert_eq!((fixture.stacks_in_use(), fixture.idle_stacks()), (0, MAX_IDLE_STACKS));
    }

    #[test]
    fn a_store_has_only_so_many_calls_in_progress() {
        let mut fixture = Fixture::new(Tier::Interpreted);
        let once = fixture.function("once");

        let mut calls: Vec<_> = (0..MAX_CALLS_IN_PROGRESS)
            .map(|_| suspended(fixture.start("once", &[0])))
            .collect();
        assert!(matches!(
            start_in_own_slot(&mut fixture.store, once, &[Value::I32(0)]),
            Err(NoStack)
        ));

        calls.pop();
        let call = suspended(fixture.start("once", &[5]));
        assert_eq!(finished(fixture.resume(call, 41)), returned(42));
    }

    #[test]
    fn a_call_that_is_resumed_once_its_store_was_interrupted_ends() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);

            let call = suspended(fixture.start("sum", &[2]));
            fixture
                .store
                .context
                .stack_limit
                .store(STACK_LIMIT_INTERRUPTED, Ordering::Relaxed);

            // The call checks the limit when it goes around its loop again.
            assert_eq!(finished(fixture.resume(call, 1)), Err(Trap::StackExhausted), "{tier:?}");
            assert_eq!(
                fixture.store.context.stack_limit.load(Ordering::Relaxed),
                STACK_LIMIT_INTERRUPTED,
                "{tier:?}"
            );
        }
    }

    #[test]
    fn a_host_function_can_start_a_suspendable_call() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);
            let once = fixture.function("once");
            let started = Rc::new(RefCell::new(None));
            let started_in_host = started.clone();
            *fixture.plain.borrow_mut() = Rc::new(move |store, value| {
                let progress = start_in_own_slot(store, once, &[Value::I32(value)]);
                *started_in_host.borrow_mut() = Some(progress);
                7
            });

            assert_eq!(finished(fixture.start("call_plain", &[5])), returned(7), "{tier:?}");

            let progress = started
                .take()
                .expect("the host function ran")
                .expect("the store has a stack");
            assert_eq!(fixture.take_suspensions(), [(vec![5], true)], "{tier:?}");
            assert_eq!(
                finished(fixture.resume(suspended(progress), 41)),
                returned(42),
                "{tier:?}"
            );
        }
    }

    #[test]
    fn a_host_function_can_resume_a_suspended_call() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);
            let parked = Rc::new(RefCell::new(Some(suspended(fixture.start("once", &[5])))));
            let parked_in_host = parked.clone();
            let resumed = Rc::new(RefCell::new(None));
            let resumed_in_host = resumed.clone();
            *fixture.plain.borrow_mut() = Rc::new(move |store, value| {
                let call = parked_in_host.take();
                *resumed_in_host.borrow_mut() = call.map(|call| resume_in_slot(store, call, returned(value)));
                7
            });

            // The host function that resumes the call is itself called by a call that can be suspended, and then
            // by one that cannot.
            assert_eq!(finished(fixture.start("call_plain", &[41])), returned(7), "{tier:?}");
            let progress = resumed.take().expect("the host function resumed the call");
            assert_eq!(finished(progress), returned(42), "{tier:?}");

            *parked.borrow_mut() = Some(suspended(fixture.start("once", &[5])));
            assert_eq!(fixture.call("call_plain", &[9]), returned(7), "{tier:?}");
            let progress = resumed.take().expect("the host function resumed the call");
            assert_eq!(finished(progress), returned(10), "{tier:?}");
        }
    }

    #[test]
    fn a_call_that_a_host_function_resumed_is_suspended_again_and_carries_on_elsewhere() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);
            let progress = Rc::new(RefCell::new(None));
            let progress_in_host = progress.clone();
            *fixture.plain.borrow_mut() = Rc::new(move |store, value| {
                let resumed = match progress_in_host.take() {
                    Some(ProgressInOwnSlot::Suspended(call)) => Some(resume_in_slot(store, call, returned(value))),
                    other => other,
                };
                *progress_in_host.borrow_mut() = resumed;
                7
            });

            // The host function that resumes the call is itself called by a call that can be suspended, and then
            // by one that cannot.
            for caller_is_suspendable in [true, false] {
                *progress.borrow_mut() = Some(fixture.start("sum", &[2]));
                let outcome = if caller_is_suspendable {
                    finished(fixture.start("call_plain", &[10]))
                } else {
                    fixture.call("call_plain", &[10])
                };
                assert_eq!(outcome, returned(7), "{tier:?}");

                let call = suspended(progress.take().expect("the call is in progress"));
                assert_eq!(finished(fixture.resume(call, 20)), returned(30), "{tier:?}");
                assert_eq!(
                    fixture.take_suspensions(),
                    [(vec![2], true), (vec![1], true)],
                    "{tier:?}"
                );
                assert!(fixture.store.context.entry_record.is_null(), "{tier:?}");
                assert_eq!(fixture.stacks_in_use(), 0, "{tier:?}");
            }
        }
    }

    #[test]
    fn a_call_is_suspended_below_frames_of_both_tiers() {
        // Compiling every function at instantiation leaves none for the interpreter.
        if !jit::enabled() || jit::options().eager {
            return;
        }
        let callers: &[&str] = &["call_once", "call_trap_after_resuming", "catch_from_once"];
        let callees: &[&str] = &["once", "trap_after_resuming"];
        for compiled in [callers, callees] {
            let mut fixture = Fixture::new(Tier::CompiledOnly(compiled));
            let exception = fixture.store.allocate_exception(fixture.error, &[7]);

            let call = suspended(fixture.start("call_once", &[5]));
            assert_eq!(finished(fixture.resume(call, 41)), returned(142), "{compiled:?}");

            let call = suspended(fixture.start("call_trap_after_resuming", &[]));
            assert_eq!(
                finished(fixture.resume(call, 0)),
                Err(Trap::Unreachable),
                "{compiled:?}"
            );

            let call = suspended(fixture.start("catch_from_once", &[5]));
            let outcome = resume_in_slot(&mut fixture.store, call, Err(Trap::UncaughtException(exception)));
            assert_eq!(finished(outcome), returned(7), "{compiled:?}");

            assert!(fixture.store.context.entry_record.is_null(), "{compiled:?}");
            assert_eq!(fixture.stacks_in_use(), 0, "{compiled:?}");
            for name in callers.iter().chain(callees) {
                assert_eq!(fixture.runs_compiled(name), compiled.contains(name), "{name}");
            }
        }
    }

    #[test]
    fn a_suspended_call_outlives_its_store() {
        let mut fixture = Fixture::new(Tier::Interpreted);
        let call = suspended(fixture.start("deep", &[100]));
        let stacks = Rc::downgrade(&fixture.store.suspension.pool);

        drop(fixture);
        // The call holds on to the store's stacks until it has given its own back.
        assert_eq!(stacks.strong_count(), 1);
        drop(call);

        assert_eq!(stacks.strong_count(), 0);
    }

    #[test]
    fn a_call_ends_where_it_is_resumed_and_not_where_it_started() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);
            let trap_after_resuming = fixture.function("trap_after_resuming");
            let started = Rc::new(RefCell::new(None));
            let started_in_host = started.clone();
            *fixture.plain.borrow_mut() = Rc::new(move |store, value| {
                *started_in_host.borrow_mut() = Some(start_in_own_slot(store, trap_after_resuming, &[]));
                value
            });

            // The call starts below a call that nothing can suspend, which ends before the call does.
            assert_eq!(fixture.call("call_plain", &[1]), returned(1), "{tier:?}");
            let call = suspended(
                started
                    .take()
                    .expect("the host function ran")
                    .expect("the store has a stack"),
            );
            assert_eq!(finished(fixture.resume(call, 0)), Err(Trap::Unreachable), "{tier:?}");

            assert!(fixture.store.context.entry_record.is_null(), "{tier:?}");
            assert_eq!(
                fixture.call("recurse_forever", &[]),
                Err(Trap::StackExhausted),
                "{tier:?}"
            );
            assert_eq!(fixture.call("double", &[4]), returned(8), "{tier:?}");
        }
    }

    #[test]
    fn calls_on_other_stacks_have_large_images_of_their_own() {
        if !jit::enabled() {
            return;
        }
        let mut fixture = Fixture::new(Tier::Compiled);
        let wide = fixture.function("wide");

        // The interpreter that the call enters calls the compiled function, with an image too large for the stack.
        let progress = start_in_own_slot(&mut fixture.store, wide, &[Value::I64(0); 70]).unwrap();
        let call = suspended(progress);
        assert_eq!(jit::large_images_in_use(), 0);

        assert_eq!(finished(fixture.resume(call, 3)), returned(3));
        assert_eq!(jit::large_images_in_use(), 0);
    }

    #[test]
    fn a_suspended_call_holds_no_reference_to_the_host_function_that_suspended_it() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);
            let references = Rc::strong_count(&fixture.suspend);

            // Nothing returns to the frames of a call that is dropped, so a reference that one of them held would
            // stay for good.
            let call = suspended(fixture.start("once", &[5]));
            assert_eq!(Rc::strong_count(&fixture.suspend), references, "{tier:?}");
            drop(call);

            assert_eq!(Rc::strong_count(&fixture.suspend), references, "{tier:?}");
        }
    }

    #[test]
    fn a_call_from_compiled_code_that_is_suspended_keeps_its_large_values_in_images_of_its_stack() {
        if !jit::enabled() {
            return;
        }
        let mut fixture = Fixture::new(Tier::Compiled);

        let call = suspended(fixture.start("suspend_with_wide", &[]));
        assert_eq!(fixture.take_suspensions(), [((1..=33).collect(), true)]);
        // The frame that waits for the host function owns nothing, so that a call that is dropped leaves nothing
        // behind: its arguments are in an image that goes away with the call.
        // SAFETY: The call is live while the test has it.
        let images_of_the_call = unsafe { (*call_in(&call)).large_images.in_use() };
        assert_eq!(images_of_the_call, 1);
        assert_eq!(jit::large_images_in_use(), 0);
        drop(call);

        let call = suspended(fixture.start("suspend_with_wide", &[]));
        assert_eq!(finished(fixture.resume(call, 7)), returned(7));
        assert_eq!(jit::large_images_in_use(), 0);
    }

    #[test]
    #[should_panic(expected = "a suspended call resumes in the store it started in")]
    fn a_suspended_call_does_not_resume_in_another_store() {
        let mut fixture = Fixture::new(Tier::Interpreted);
        let mut other = Fixture::new(Tier::Interpreted);

        let call = suspended(fixture.start("once", &[5]));

        other.resume(call, 41);
    }

    #[test]
    fn a_slot_holds_one_call_after_another() {
        let mut fixture = Fixture::new(Tier::Interpreted);
        let once = fixture.function("once");
        let slot = SuspendedCallSlot::default();

        for _ in 0..2 {
            let started = fixture.store.invoke_suspendable(once, &[Value::I32(5)], &slot);
            assert!(matches!(started, Ok(Progress::Suspended)));
            assert!(slot.call().is_some());

            let Progress::Finished(outcome) = fixture.store.resume(&slot, returned(41)) else {
                panic!("the call was suspended");
            };
            assert_eq!(outcome, returned(42));
            assert!(slot.call().is_none());
        }
    }

    #[test]
    #[should_panic(expected = "a call starts in a slot that holds none")]
    fn a_call_does_not_start_in_the_slot_of_a_suspended_call() {
        let mut fixture = Fixture::new(Tier::Interpreted);
        let once = fixture.function("once");
        let slot = suspended(fixture.start("once", &[5]));

        let _ = fixture.store.invoke_suspendable(once, &[Value::I32(5)], &slot);
    }

    #[test]
    #[should_panic(expected = "a slot holds one call")]
    fn a_call_is_not_suspended_into_the_slot_that_another_call_took_meanwhile() {
        let mut fixture = Fixture::new(Tier::Interpreted);
        let keep = fixture.function("keep");
        let once = fixture.function("once");
        let slot = Rc::new(SuspendedCallSlot::default());
        let slot_in_host = slot.clone();
        // The slot holds no call while the call that started in it runs, so another one starts in it.
        *fixture.plain.borrow_mut() = Rc::new(move |store, value| {
            let _ = store.invoke_suspendable(once, &[Value::I32(5)], &slot_in_host);
            value
        });

        let _ = fixture.store.invoke_suspendable(keep, &[Value::I64(0)], &slot);
    }

    #[test]
    #[should_panic(expected = "a slot holds one call")]
    fn a_call_does_not_end_with_another_call_in_its_slot() {
        let mut fixture = Fixture::new(Tier::Interpreted);
        let call_plain = fixture.function("call_plain");
        let once = fixture.function("once");
        let slot = Rc::new(SuspendedCallSlot::default());
        let slot_in_host = slot.clone();
        *fixture.plain.borrow_mut() = Rc::new(move |store, value| {
            let _ = store.invoke_suspendable(once, &[Value::I32(5)], &slot_in_host);
            value
        });

        let _ = fixture.store.invoke_suspendable(call_plain, &[Value::I32(0)], &slot);
    }

    #[test]
    #[should_panic(expected = "the slot holds a suspended call")]
    fn a_slot_that_holds_no_call_resumes_none() {
        let mut fixture = Fixture::new(Tier::Interpreted);

        fixture.store.resume(&SuspendedCallSlot::default(), returned(41));
    }

    /// Values that no word of a stack holds unless a frame on it keeps them.
    const KEPT: i64 = 0x1234_5678_9abc_def1;
    const OTHER_KEPT: i64 = 0x0fed_cba9_8765_4321;

    fn has_word(words: *const usize, count: usize, value: i64) -> bool {
        // SAFETY: The tests pass the words of a stack that waits.
        (0..count).any(|index| unsafe { words.add(index).read() } == value as usize)
    }

    /// Starts a suspendable call of the function `keep`, which calls `plain` and then suspends.
    fn start_keeping(store: &mut Store, keep: FunctionAddress, value: i64) -> SuspendedCallSlot {
        let progress = start_in_own_slot(store, keep, &[Value::I64(value)]);
        suspended(progress.expect("the store has a stack for the call"))
    }

    #[test]
    fn the_words_of_the_stack_of_a_suspended_call_hold_what_its_frames_keep() {
        for tier in tiers() {
            let mut fixture = Fixture::new(tier);
            let keep = fixture.function("keep");

            let call = start_keeping(&mut fixture.store, keep, KEPT);

            // SAFETY: The call is suspended, and live while the test has it.
            let ((words, count), stack_pointer, top) = unsafe {
                let call = call_in(&call);
                (
                    Call::words_of_suspended_stack(call),
                    (*call).stack_pointer,
                    Call::stack_of(call).top(),
                )
            };
            // From where the switch that suspended the call left the registers it saved, up to the top.
            assert_eq!(words as usize, stack_pointer, "{tier:?}");
            assert_eq!(words as usize + count * size_of::<usize>(), top, "{tier:?}");
            assert!(has_word(words, count, KEPT), "{tier:?}");
            let outcome = finished(resume_in_slot(&mut fixture.store, call, returned(0)));
            assert_eq!(
                outcome,
                Ok(MarkedValues::without_references(&[Value::I64(KEPT)])),
                "{tier:?}"
            );
        }
    }

    #[test]
    fn the_running_calls_are_those_that_wait_for_the_stack_of_the_thread() {
        // Compiled code may keep the value in a register that calls keep, which is then on the thread's stack.
        let mut fixture = Fixture::new(Tier::Interpreted);
        let keep = fixture.function("keep");
        // How many calls ran each time this looked, and which of the two values their stacks held.
        let look = |store: &Store| {
            let (mut calls, mut kept, mut other_kept) = (0, false, false);
            store.roots.running_calls.for_each_stack(|words, count| {
                calls += 1;
                kept |= has_word(words, count, KEPT);
                other_kept |= has_word(words, count, OTHER_KEPT);
            });
            (calls, kept, other_kept)
        };
        let seen = Rc::new(RefCell::new(Vec::new()));
        let inner_call = Rc::new(RefCell::new(None));

        let (seen_in_host, inner_call_in_host) = (seen.clone(), inner_call.clone());
        *fixture.plain.borrow_mut() = Rc::new(move |store, value| {
            let is_in_outer_call = seen_in_host.borrow().is_empty();
            seen_in_host.borrow_mut().push(look(store));
            if is_in_outer_call {
                let inner_call = start_keeping(store, keep, OTHER_KEPT);
                seen_in_host.borrow_mut().push(look(store));
                *inner_call_in_host.borrow_mut() = Some(inner_call);
            }
            value
        });
        let outer_call = start_keeping(&mut fixture.store, keep, KEPT);

        // The outer call alone, then both while the inner one ran, then the outer one alone once that was suspended.
        assert_eq!(*seen.borrow(), [(1, true, false), (2, true, true), (1, true, false)]);
        assert_eq!(look(&fixture.store), (0, false, false));
        drop((outer_call, inner_call.take()));
    }

    #[cfg(not(windows))]
    #[repr(C)]
    struct UnwindContext {
        _opaque: [u8; 0],
    }

    #[cfg(not(windows))]
    unsafe extern "C" {
        fn _Unwind_Backtrace(
            note_frame: unsafe extern "C" fn(*mut UnwindContext, *mut c_void) -> i32,
            argument: *mut c_void,
        ) -> i32;
        fn _Unwind_GetIP(context: *mut UnwindContext) -> usize;
        fn _Unwind_GetRegionStart(context: *mut UnwindContext) -> usize;
    }

    /// The function of every frame that the unwinder finds, from the frame of this function on, as the address the
    /// function starts at.
    #[cfg(not(windows))]
    #[inline(never)]
    fn functions_of_frames() -> Vec<usize> {
        unsafe extern "C" fn note_function(context: *mut UnwindContext, functions: *mut c_void) -> i32 {
            // SAFETY: The unwinder passes its context and the vector that `functions_of_frames()` gave it.
            unsafe {
                // The unwinder of Linux also reports where a walk ended, which is no frame.
                if _Unwind_GetIP(context) != 0 {
                    (*functions.cast::<Vec<usize>>()).push(_Unwind_GetRegionStart(context));
                }
            }
            0
        }

        let mut functions = Vec::new();
        // SAFETY: The callback gets the vector, which outlives the walk.
        unsafe { _Unwind_Backtrace(note_function, (&raw mut functions).cast()) };
        functions
    }

    #[cfg(windows)]
    #[inline(never)]
    fn functions_of_frames() -> Vec<usize> {
        #[repr(C, align(16))]
        struct Context([u8; 1232]);
        #[repr(C)]
        struct RuntimeFunction {
            begin: u32,
            _end: u32,
            _unwind_info: u32,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn RtlCaptureContext(context: *mut Context);
            fn RtlLookupFunctionEntry(pc: u64, image_base: *mut u64, history: *mut c_void) -> *const RuntimeFunction;
            fn RtlVirtualUnwind(
                handler_type: u32,
                image_base: u64,
                pc: u64,
                function: *const RuntimeFunction,
                context: *mut Context,
                handler_data: *mut *mut c_void,
                establisher_frame: *mut u64,
                context_pointers: *mut c_void,
            ) -> *mut c_void;
        }
        const RSP_OFFSET: usize = 0x98;
        const RIP_OFFSET: usize = 0xf8;
        const MAX_FRAMES: usize = 256;

        let mut context = Context([0; 1232]);
        let mut functions = Vec::new();
        unsafe {
            let register = |context: &mut Context, offset: usize| context.0.as_mut_ptr().add(offset).cast::<u64>();
            RtlCaptureContext(&raw mut context);
            while functions.len() < MAX_FRAMES {
                let pc = *register(&mut context, RIP_OFFSET);
                if pc == 0 {
                    break;
                }
                let mut image_base = 0;
                let function = RtlLookupFunctionEntry(pc, &raw mut image_base, std::ptr::null_mut());
                if function.is_null() {
                    functions.push(pc as usize);
                    let stack_pointer = *register(&mut context, RSP_OFFSET);
                    *register(&mut context, RIP_OFFSET) = *(stack_pointer as *const u64);
                    *register(&mut context, RSP_OFFSET) = stack_pointer + 8;
                    continue;
                }
                functions.push((image_base + u64::from((*function).begin)) as usize);
                let mut handler_data = std::ptr::null_mut();
                let mut establisher_frame = 0;
                RtlVirtualUnwind(
                    0,
                    image_base,
                    pc,
                    function,
                    &raw mut context,
                    &raw mut handler_data,
                    &raw mut establisher_frame,
                    std::ptr::null_mut(),
                );
            }
        }
        functions
    }

    #[test]
    fn a_backtrace_from_a_call_goes_on_with_the_frames_of_what_started_the_call() {
        // The call is of a host function, so that the frames on its stack are the runtime's alone: the unwinder
        // knows nothing of the frames of WebAssembly.
        let mut store = Box::new(Store::new());
        let from_the_host_function = Rc::new(RefCell::new(Vec::new()));
        let from_the_host_function_in_host = from_the_host_function.clone();
        let host_function = store.allocate_host_function(
            FuncType {
                params: vec![],
                results: vec![],
            },
            Rc::new(move |_: &mut Store, _: &[Value]| {
                *from_the_host_function_in_host.borrow_mut() = functions_of_frames();
                Ok(MarkedValues::default())
            }),
        );

        let progress = start_in_own_slot(&mut store, host_function, &[]).unwrap();
        let from_here = functions_of_frames();
        assert_eq!(finished(progress), Ok(MarkedValues::default()));

        // A walk from here has the frame of `functions_of_frames()` and then those of this test and its callers.
        let callers = &from_here[1..];
        assert!(!callers.is_empty());
        let from_the_host_function = from_the_host_function.take();
        let entry = run_function_of_call as unsafe extern "C" fn(*mut c_void) -> ! as usize;
        let entry_frame = from_the_host_function.iter().position(|function| *function == entry);
        let frames_after_the_entry = &from_the_host_function[entry_frame.expect("the walk reaches the entry") + 1..];
        assert!(frames_after_the_entry.ends_with(callers));
    }
}
