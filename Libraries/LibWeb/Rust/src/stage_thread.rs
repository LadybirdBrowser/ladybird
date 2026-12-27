/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The threads a document's rendering runs on beside the host's: the Render thread, which runs the jobs on every
//! document's render state that the host does not run itself, and the Paint thread, which records display lists from
//! the frames the render states publish.
//!
//! There is one of each per process, spawned the first time it is handed a job. A WebContent process runs every
//! document it hosts on its one main thread, so a thread per process is also a thread per event loop. The host waits
//! for a job it hands a thread with [`StageThread::run`], which may borrow from the host's frame. A job it submits
//! with [`StageThread::submit`] owns everything it reads instead, and runs beside the host: the host goes on, and
//! takes the job's answer in from its [`InFlight`] once it has finished. A job it posts with [`StageThread::post`] owns
//! what it reads too, and nobody takes it in.
//!
//! A thread waiting on the other side of a hand-off sleeps until that side wakes it: a stage thread for its next job,
//! a host for the answer of a job it handed out. Nothing spins or polls, so a waiting thread takes no CPU from the
//! threads that run.

use crate::render_state::TaskBoundary;
use ak::thread_qos::{ThreadQoS, set_current_thread_qos};
use smallvec::SmallVec;
use std::cell::{Cell, RefCell, UnsafeCell};
use std::marker::PhantomData;
use std::panic::AssertUnwindSafe;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::Thread;
use std::time::{Duration, Instant};

// This crate is not instrumented by ThreadSanitizer, so TSan cannot see the ordering the hand-off gives between the
// host's thread and a stage thread. Tell it explicitly, or every access a stage thread makes to what the host wrote
// would be reported as a race.
#[cfg(feature = "thread-sanitizer")]
pub(crate) mod tsan {
    unsafe extern "C" {
        // NB: The TSan runtime only uses the address as a synchronization key, and never reads or writes through it.
        safe fn __tsan_acquire(address: *mut std::ffi::c_void);
        safe fn __tsan_release(address: *mut std::ffi::c_void);
    }

    pub(crate) fn release(key: &std::sync::atomic::AtomicBool) {
        __tsan_release(std::ptr::from_ref(key).cast_mut().cast());
    }

    pub(crate) fn acquire(key: &std::sync::atomic::AtomicBool) {
        __tsan_acquire(std::ptr::from_ref(key).cast_mut().cast());
    }
}

#[cfg(not(feature = "thread-sanitizer"))]
pub(crate) mod tsan {
    pub(crate) fn release(_: &std::sync::atomic::AtomicBool) {}
    pub(crate) fn acquire(_: &std::sync::atomic::AtomicBool) {}
}

/// A thread that runs the jobs other threads hand it, one at a time: each while the thread that handed it waits, or
/// beside the thread that submitted it.
pub(crate) struct StageThread {
    thread: Thread,
    shared: &'static Shared,
}

/// What a stage thread shares with the threads that hand it jobs.
struct Shared {
    /// The jobs handed to the thread and not taken yet, the last one handed first, each linked to the one handed
    /// before it.
    handed: AtomicPtr<JobHeader>,
    /// What names the thread to ThreadSanitizer, which sees the ordering the hand-off gives only through it.
    tsan_key: AtomicBool,
}

impl Shared {
    /// Notes that a job has run, which `unfinished` counted among those its thread made, before the thread tells
    /// whoever waits for it.
    fn note_ran(&self, unfinished: Option<Arc<AtomicUsize>>) {
        tsan::release(&self.tsan_key);
        if let Some(unfinished) = unfinished {
            unfinished.fetch_sub(1, Ordering::Release);
        }
    }
}

/// How many of the jobs a thread made for each stage thread have yet to run, by the address of what the stage thread
/// shares.
/// Beside each count, how many of those jobs are reclaimable ones that claimed their payload and have yet to finish.
type UnfinishedJobCounts = SmallVec<[(usize, HandedCounts); 2]>;

#[derive(Clone, Default)]
struct HandedCounts {
    unfinished: Arc<AtomicUsize>,
    claimed: Arc<AtomicUsize>,
}

thread_local! {
    /// How many of the jobs the calling thread made for each stage thread have yet to run.
    static UNFINISHED_HANDED: RefCell<UnfinishedJobCounts> = RefCell::new(SmallVec::new());
}

static THREAD_SETUP: OnceLock<extern "C" fn()> = OnceLock::new();

/// Gives the calling thread the class of a stage thread, and runs the setup `stage_thread_set_thread_setup` installed.
/// For stage threads and those that serve the same purpose.
pub(crate) fn run_thread_setup() {
    // NB: The main thread waits for these threads to produce a frame, so they run at its own class. Below it, any busy
    //     thread of another process could keep it waiting. They still work at a lower one.
    let _ = set_current_thread_qos(ThreadQoS::UserInteractive, -1);
    if let Some(setup) = THREAD_SETUP.get() {
        setup();
    }
}

/// Makes each stage thread run `setup` first thing once it starts. Call it before any is handed a job; the first setup
/// installed stays.
#[unsafe(no_mangle)]
pub extern "C" fn stage_thread_set_thread_setup(setup: extern "C" fn()) {
    let _ = THREAD_SETUP.set(setup);
}

static FLIGHT_FINISHED: OnceLock<extern "C" fn()> = OnceLock::new();

/// Makes a stage thread call `finished` each time a job submitted to it finishes, on that thread, so that the thread
/// that submitted the job takes its answer in. Call it before any job is submitted; the first callback installed stays.
#[unsafe(no_mangle)]
pub extern "C" fn stage_thread_set_flight_finished(finished: extern "C" fn()) {
    let _ = FLIGHT_FINISHED.set(finished);
}

// Building and laying out boxes recurse once per tree level. The 8 MiB Linux and macOS give a process's main thread
// overflowed at about 5700 nested elements in release builds and fewer in debug builds. A thread stack is reserved,
// not committed, so the larger size costs address space only.
pub(crate) const STAGE_THREAD_STACK_SIZE: usize = 64 * 1024 * 1024;

/// How long a stage thread waits for a job before it gives back the memory it freed.
const IDLE_MEMORY_RELEASE_DELAY: Duration = Duration::from_secs(1);

impl StageThread {
    /// Spawns a thread named `name`, which lives as long as the process, and which calls `release_more` once it has
    /// given back the memory it freed.
    pub(crate) fn spawn(name: &str, release_more: fn()) -> Self {
        let shared: &'static Shared = Box::leak(Box::new(Shared {
            handed: AtomicPtr::new(std::ptr::null_mut()),
            tsan_key: AtomicBool::new(false),
        }));
        let spawned = std::thread::Builder::new()
            .name(name.into())
            .stack_size(STAGE_THREAD_STACK_SIZE)
            .spawn(move || {
                run_thread_setup();
                let mut release_memory_at = None;
                loop {
                    let last = loop {
                        if let Some(last) = NonNull::new(shared.handed.swap(std::ptr::null_mut(), Ordering::Acquire)) {
                            break last;
                        }
                        let Some(deadline) = release_memory_at else {
                            std::thread::park();
                            continue;
                        };
                        // NB: An unpark this thread did not wait for makes the next park return at once, so this
                        //     goes by the clock.
                        let now = Instant::now();
                        if now < deadline {
                            std::thread::park_timeout(deadline - now);
                            continue;
                        }
                        // NB: The allocator keeps what a thread freed until the thread allocates again, which an idle
                        //     thread does not do. Standalone Rust tests do not link the C++ allocator.
                        #[cfg(feature = "allocator")]
                        ak::release_unused_allocator_memory();
                        release_more();
                        release_memory_at = None;
                    };
                    tsan::acquire(&shared.tsan_key);
                    let mut next = Some(in_handed_order(last));
                    while let Some(job) = next {
                        // SAFETY: `StageThread::run` keeps the job it hands out live until it is done, and
                        // `StageThread::submit` gives up the job it hands out to this thread. Its link is read before
                        // it runs, as the thread that handed it may leave the frame it is in once it is done.
                        unsafe {
                            next = job.as_ref().next.get();
                            (job.as_ref().run)(job, shared);
                        }
                    }
                    release_memory_at = Some(Instant::now() + IDLE_MEMORY_RELEASE_DELAY);
                }
            })
            .expect("a stage thread could not be started");
        Self {
            thread: spawned.thread().clone(),
            shared,
        }
    }

    /// Whether the calling thread is this one.
    pub(crate) fn is_current(&self) -> bool {
        std::thread::current().id() == self.thread.id()
    }

    /// Runs `job` on this thread, or right here on this thread itself, and returns what it answers. The calling thread
    /// waits until the job is done, so the job may borrow from its frame, as a scoped thread's may. A job that panics
    /// panics here.
    pub(crate) fn run<R: Send>(&self, job: impl FnOnce() -> R + Send) -> R {
        if self.is_current() {
            return job();
        }
        // A test that holds the Render thread in its claim of a style update gives way to a job another thread waits
        // for, which would otherwise wait behind the hold forever.
        #[cfg(not(test))]
        if std::ptr::eq(self, render_thread()) {
            crate::painting::recording_slot::yield_claim_hold_for_testing();
        }
        let mut answer = None;
        let job = JobInFrame::new(
            || answer = Some(std::panic::catch_unwind(AssertUnwindSafe(job))),
            self.count_unfinished(),
        );
        self.hand(NonNull::from(&job).cast());
        wait_for(|| job.done.load(Ordering::Acquire).then_some(()));
        tsan::acquire(&self.shared.tsan_key);
        drop(job);
        match answer.expect("a job handed out runs before it is done") {
            Ok(answer) => answer,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    /// Submits `job` to this thread and goes on: the job owns what it reads, and runs after the jobs handed to the
    /// thread before it. The calling thread takes what the job answers in from the flight once it has finished, and a
    /// job that panics panics there.
    pub(crate) fn submit<R: Send + 'static>(
        &'static self,
        job: impl FnOnce(&StopWord) -> R + Send + 'static,
    ) -> InFlight<R> {
        let (flight, parked) = self.park(job);
        drop(parked);
        flight
    }

    /// Submits `job` as [`Self::submit`] does, but hands it to this thread only once the parked job is dropped, so that
    /// a test holds the flight without holding the thread up for the jobs handed to it meanwhile.
    pub(crate) fn park<R: Send + 'static>(
        &'static self,
        job: impl FnOnce(&StopWord) -> R + Send + 'static,
    ) -> (InFlight<R>, ParkedJob) {
        let flight = Flight::pending();
        let parked = ParkedJob {
            thread: self,
            header: SubmittedJob::give_up(job, Arc::clone(&flight), self.count_unfinished()),
        };
        let flight = InFlight {
            flight,
            reclaimable: None,
            not_send_or_sync: PhantomData,
        };
        (flight, parked)
    }

    /// Submits `job` as [`Self::submit`] does, but the submitting thread may take it back with [`InFlight::reclaim`]
    /// until this thread claims it, which it does inside `hold`, as it runs it: whatever orders the job against the
    /// submitting thread's own work, such as the render owner's slot.
    pub(crate) fn submit_reclaimable<R: Send + 'static>(
        &'static self,
        job: impl FnOnce(&StopWord) -> R + Send + 'static,
        hold: fn(&mut dyn FnMut()),
    ) -> InFlight<R> {
        let flight = Flight::pending();
        let landing = Arc::clone(&flight);
        let job: FlightJob<R> = Box::new(job);
        // NB: A submitted job lands its answer after it gave up the hold, so it never counts as claimed.
        let reclaimable = self.post_reclaimable_counting(job, false, move |mut claim| {
            let mut answer = None;
            hold(&mut || {
                if let Some(job) = claim.claim() {
                    answer = Some(std::panic::catch_unwind(AssertUnwindSafe(|| job(&landing.stop))));
                }
            });
            // NB: The job counts as run before it lands, so the submitting thread that lands it finds nothing left to
            //     wait for.
            drop(claim);
            if let Some(answer) = answer {
                land_relayed(&landing, answer);
            }
        });
        InFlight {
            flight,
            reclaimable: Some(reclaimable),
            not_send_or_sync: PhantomData,
        }
    }

    /// Posts `job` to this thread and goes on: the job owns what it reads, runs after the jobs handed to the thread
    /// before it, and answers nothing. A job posted from this thread runs once the job it is posted from is done.
    pub(crate) fn post(&self, job: impl FnOnce() + Send + 'static) {
        self.hand(PostedJob::give_up(job, self.count_unfinished()));
    }

    /// Posts a job to this thread that runs `run` with what `claim` takes of `payload`, as [`Self::post`] does, but which
    /// the calling thread may take `payload` back from with [`Reclaimable::reclaim`] until the job claims it. A job whose
    /// payload was taken back counts as run: the calling thread has done its work itself.
    pub(crate) fn post_reclaimable<T: Send + 'static>(
        &self,
        payload: T,
        run: impl FnOnce(Claim<T>) + Send + 'static,
    ) -> Reclaimable<T> {
        self.post_reclaimable_counting(payload, true, run)
    }

    /// Posts a reclaimable job, which counts as claimed (see [`Self::only_claimed_jobs_unfinished_from_here`]) from the
    /// time it claims its payload to the time its claim is dropped where `counts_claim`.
    fn post_reclaimable_counting<T: Send + 'static>(
        &self,
        payload: T,
        counts_claim: bool,
        run: impl FnOnce(Claim<T>) + Send + 'static,
    ) -> Reclaimable<T> {
        let job = Arc::new(ReclaimableJob {
            state: AtomicU8::new(ReclaimableJob::<T>::PENDING),
            payload: Mutex::new(Some(payload)),
            unfinished: self.count_unfinished(),
            claimed: counts_claim.then(|| self.handed_counts().claimed),
        });
        let claim = Claim {
            job: Arc::clone(&job),
            claimed: false,
        };
        // NB: The job is counted among the unfinished ones through `ReclaimableJob::unfinished`, which whoever takes the
        //     payload uncounts, so the posted job itself counts nothing.
        self.hand(PostedJob::give_up(move || run(claim), Arc::new(AtomicUsize::new(1))));
        Reclaimable(job)
    }

    /// Hands the job `header` heads to this thread, which runs it after the jobs handed to it before.
    fn hand(&self, header: NonNull<JobHeader>) {
        tsan::release(&self.shared.tsan_key);
        let before = self
            .shared
            .handed
            .update(Ordering::Release, Ordering::Relaxed, |before| {
                // SAFETY: Nothing else reaches the job until it is handed out.
                unsafe { header.as_ref() }.next.set(NonNull::new(before));
                header.as_ptr()
            });
        // The thread takes every job handed to it at once, so the one that handed the first job it has not taken yet
        // wakes it for all of them.
        if before.is_null() {
            self.thread.unpark();
        }
    }

    /// Counts a job the calling thread makes for this thread among those that have yet to run, which the job uncounts
    /// once it has run.
    fn count_unfinished(&self) -> Arc<AtomicUsize> {
        let counts = self.handed_counts();
        counts.unfinished.fetch_add(1, Ordering::Relaxed);
        counts.unfinished
    }

    /// The counts of the jobs the calling thread made for this thread.
    fn handed_counts(&self) -> HandedCounts {
        let key = self.key();
        UNFINISHED_HANDED.with_borrow_mut(|handed| match handed.iter().find(|(of, _)| *of == key) {
            Some((_, counts)) => counts.clone(),
            None => {
                let counts = HandedCounts::default();
                handed.push((key, counts.clone()));
                counts
            }
        })
    }

    /// Whether this thread has run every job the calling thread made for it, so that nothing the calling thread asked
    /// of it waits to run.
    pub(crate) fn ran_every_job_handed_from_here(&self) -> bool {
        let key = self.key();
        let done = UNFINISHED_HANDED.with_borrow(|unfinished| {
            unfinished
                .iter()
                .find(|(of, _)| *of == key)
                .is_none_or(|(_, counts)| counts.unfinished.load(Ordering::Acquire) == 0)
        });
        if done {
            tsan::acquire(&self.shared.tsan_key);
        }
        done
    }

    /// Whether every job the calling thread made for this thread that has yet to finish is a reclaimable one that
    /// claimed its payload: each claims inside whatever orders it against the calling thread's own work, such as the
    /// render owner's slot, so work the calling thread does under that same order runs after all of them.
    pub(crate) fn only_claimed_jobs_unfinished_from_here(&self) -> bool {
        let key = self.key();
        UNFINISHED_HANDED.with_borrow(|handed| {
            handed.iter().find(|(of, _)| *of == key).is_none_or(|(_, counts)| {
                // NB: The jobs unfinished are counted before the claimed ones. No job is made meanwhile, so every job
                //     counted claimed then was unfinished before: as many claimed as were unfinished means all were.
                let unfinished = counts.unfinished.load(Ordering::Acquire);
                unfinished <= counts.claimed.load(Ordering::Acquire)
            })
        })
    }

    /// The key the calling thread counts the jobs it made for this thread by.
    fn key(&self) -> usize {
        std::ptr::from_ref(self.shared).addr()
    }
}

/// Relinks the jobs a stage thread took, the last one handed `last` and each linked to the one handed before it, so
/// that each links to the one handed after it, and answers the first one handed.
fn in_handed_order(last: NonNull<JobHeader>) -> NonNull<JobHeader> {
    let (mut job, mut after) = (last, None);
    // SAFETY: A job handed out and not run yet stays live, and only the stage thread that took it reaches it.
    while let Some(before) = unsafe { job.as_ref() }.next.replace(after) {
        after = Some(job);
        job = before;
    }
    job
}

/// What a stage thread knows of a job handed to it: how to run it, which the job's kind says.
struct JobHeader {
    /// Runs the job this header heads, and tells whoever takes its answer that it is done, after it has noted on the
    /// thread's shared state that it ran.
    run: unsafe fn(NonNull<JobHeader>, &Shared),
    /// The count of unfinished jobs of the thread that made the job, which the job is counted in until it has run.
    unfinished: Cell<Option<Arc<AtomicUsize>>>,
    /// Until the stage thread takes the job, the job handed to it before this one and not taken yet; then, the job it
    /// runs after this one.
    next: Cell<Option<NonNull<JobHeader>>>,
}

/// A job a thread hands a stage thread, in the frame of the thread that handed it.
#[repr(C)]
struct JobInFrame<F> {
    // First, so that a pointer to the header points to the job.
    header: JobHeader,
    /// The thread that waits for the job, which the stage thread takes to wake it.
    waiting: UnsafeCell<Option<Thread>>,
    done: AtomicBool,
    job: UnsafeCell<Option<F>>,
}

impl<F: FnOnce() + Send> JobInFrame<F> {
    /// A job the calling thread is to hand out and wait for.
    fn new(job: F, unfinished: Arc<AtomicUsize>) -> Self {
        Self {
            header: JobHeader {
                run: Self::run_handed,
                unfinished: Cell::new(Some(unfinished)),
                next: Cell::new(None),
            },
            waiting: UnsafeCell::new(Some(std::thread::current())),
            done: AtomicBool::new(false),
            job: UnsafeCell::new(Some(job)),
        }
    }

    /// Runs the job `header` heads, then tells the thread that waits for it that it is done.
    ///
    /// # Safety
    ///
    /// `header` must head a live `JobInFrame<F>` that was handed out to the calling thread and is not done yet, which
    /// nothing else reaches meanwhile.
    unsafe fn run_handed(header: NonNull<JobHeader>, shared: &Shared) {
        let job = header.cast::<Self>();
        // SAFETY: Guaranteed by the caller: the thread that handed the job out reaches none of it until `done`.
        let unfinished = unsafe { job.as_ref() }.header.unfinished.take();
        // SAFETY: As above.
        let waiting = unsafe {
            if let Some(run) = (*job.as_ref().job.get()).take() {
                run();
            }
            (*job.as_ref().waiting.get()).take()
        };
        shared.note_ran(unfinished);
        // SAFETY: As above. The waiting thread may leave the frame the job is in as soon as it sees `done`.
        unsafe { job.as_ref() }.done.store(true, Ordering::Release);
        if let Some(waiting) = waiting {
            waiting.unpark();
        }
    }
}

/// A submitted job not handed to its stage thread yet, which it is handed once this drops.
pub(crate) struct ParkedJob {
    thread: &'static StageThread,
    header: NonNull<JobHeader>,
}

// SAFETY: The job is given up, and `Send`, as are what it answers and the flight it lands in.
unsafe impl Send for ParkedJob {}

impl Drop for ParkedJob {
    fn drop(&mut self) {
        self.thread.hand(self.header);
    }
}

/// A job a thread submits to a stage thread, on the heap, which the stage thread frees once it has run it.
#[repr(C)]
struct SubmittedJob<F, R> {
    // First, so that a pointer to the header points to the job.
    header: JobHeader,
    job: F,
    flight: Arc<Flight<R>>,
}

impl<F: FnOnce(&StopWord) -> R + Send, R: Send> SubmittedJob<F, R> {
    /// The header of `job` on the heap, which the stage thread it is handed to frees, and lands in `flight`.
    fn give_up(job: F, flight: Arc<Flight<R>>, unfinished: Arc<AtomicUsize>) -> NonNull<JobHeader> {
        let job = Box::new(Self {
            header: JobHeader {
                run: Self::run_submitted,
                unfinished: Cell::new(Some(unfinished)),
                next: Cell::new(None),
            },
            job,
            flight,
        });
        NonNull::from(Box::leak(job)).cast()
    }

    /// Runs the job `header` heads, frees it, and lands what it answered in its flight.
    ///
    /// # Safety
    ///
    /// `header` must come from [`Self::give_up`], and be handed out to the calling thread only.
    unsafe fn run_submitted(header: NonNull<JobHeader>, shared: &Shared) {
        // SAFETY: Guaranteed by the caller: the submitting thread gave the job up.
        let job = unsafe { Box::from_raw(header.cast::<Self>().as_ptr()) };
        let Self { header, job, flight } = *job;
        let answer = std::panic::catch_unwind(AssertUnwindSafe(|| job(&flight.stop)));
        shared.note_ran(header.unfinished.take());
        flight.land(answer);
        if let Some(finished) = FLIGHT_FINISHED.get() {
            finished();
        }
    }
}

/// A job a thread posts to a stage thread, on the heap, which the stage thread frees once it has run it.
#[repr(C)]
struct PostedJob<F> {
    // First, so that a pointer to the header points to the job.
    header: JobHeader,
    job: F,
}

impl<F: FnOnce() + Send> PostedJob<F> {
    /// The header of `job` on the heap, which the stage thread it is handed to frees.
    fn give_up(job: F, unfinished: Arc<AtomicUsize>) -> NonNull<JobHeader> {
        let job = Box::new(Self {
            header: JobHeader {
                run: Self::run_posted,
                unfinished: Cell::new(Some(unfinished)),
                next: Cell::new(None),
            },
            job,
        });
        NonNull::from(Box::leak(job)).cast()
    }

    /// Runs the job `header` heads and frees it. A job that panics ends the process, as nobody takes its panic in.
    ///
    /// # Safety
    ///
    /// `header` must come from [`Self::give_up`], and be handed out to the calling thread only.
    unsafe fn run_posted(header: NonNull<JobHeader>, shared: &Shared) {
        // SAFETY: Guaranteed by the caller: the posting thread gave the job up.
        let job = unsafe { Box::from_raw(header.cast::<Self>().as_ptr()) };
        let Self { header, job } = *job;
        if std::panic::catch_unwind(AssertUnwindSafe(job)).is_err() {
            std::process::abort();
        }
        shared.note_ran(header.unfinished.take());
    }
}

/// A job posted with [`StageThread::post_reclaimable`], whose payload either its thread or the thread that posted it
/// takes, whichever comes first.
struct ReclaimableJob<T> {
    state: AtomicU8,
    payload: Mutex<Option<T>>,
    /// The count of unfinished jobs of the thread that posted the job, which counts it until its payload is taken and,
    /// where the job took it, it has run.
    unfinished: Arc<AtomicUsize>,
    /// The count of the reclaimable jobs of that thread that claimed their payload and have yet to finish, where the job
    /// counts in it.
    claimed: Option<Arc<AtomicUsize>>,
}

impl<T> ReclaimableJob<T> {
    const PENDING: u8 = 0;
    const RUNNING: u8 = 1;
    const RECLAIMED: u8 = 2;

    fn take(&self, state: u8) -> Option<T> {
        self.state
            .compare_exchange(Self::PENDING, state, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        self.payload.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

/// The handle the thread that posted a reclaimable job keeps of it.
pub(crate) struct Reclaimable<T>(Arc<ReclaimableJob<T>>);

impl<T> Reclaimable<T> {
    /// Takes the job's payload back where the job has not claimed it yet, so that the job does nothing and counts as
    /// run.
    pub(crate) fn reclaim(&self) -> Option<T> {
        let payload = self.0.take(ReclaimableJob::<T>::RECLAIMED)?;
        self.0.unfinished.fetch_sub(1, Ordering::Release);
        Some(payload)
    }

    /// Whether the job claimed its payload or had it taken back.
    pub(crate) fn is_taken(&self) -> bool {
        self.0.state.load(Ordering::Acquire) != ReclaimableJob::<T>::PENDING
    }
}

/// What a reclaimable job claims its payload with, where the thread that posted it has not taken it back. Whatever
/// orders the job against the posting thread's own work, such as the render owner's slot, has to be held as it claims.
pub(crate) struct Claim<T> {
    job: Arc<ReclaimableJob<T>>,
    claimed: bool,
}

impl<T> Claim<T> {
    /// The payload, unless the thread that posted the job took it back.
    pub(crate) fn claim(&mut self) -> Option<T> {
        let payload = self.job.take(ReclaimableJob::<T>::RUNNING)?;
        if let Some(claimed) = &self.job.claimed {
            claimed.fetch_add(1, Ordering::Release);
        }
        self.claimed = true;
        Some(payload)
    }
}

impl<T> Drop for Claim<T> {
    fn drop(&mut self) {
        if self.claimed {
            // NB: Uncounted as claimed before as unfinished, so that it never counts as claimed and not unfinished.
            if let Some(claimed) = &self.job.claimed {
                claimed.fetch_sub(1, Ordering::Release);
            }
            self.job.unfinished.fetch_sub(1, Ordering::Release);
        }
    }
}

/// What a submitted job shares with the thread that submitted it.
struct Flight<R> {
    /// Whether the job has finished, and its answer has landed.
    finished: AtomicBool,
    stop: StopWord,
    landing: Mutex<Landing<R>>,
}

/// What the thread that submitted a job tells it once it waits for it: the job skips what it may leave undone, to
/// answer sooner.
#[derive(Default)]
pub(crate) struct StopWord(AtomicBool);

impl StopWord {
    /// A stop word that is said, for a job its submitting thread took back to run while it waits.
    pub(crate) fn said() -> Self {
        Self(AtomicBool::new(true))
    }

    /// Whether the thread that submitted the job waits for it.
    pub(crate) fn is_said(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Where a submitted job's answer lands, and the thread that waits for it, if one does.
struct Landing<R> {
    answer: Option<std::thread::Result<R>>,
    joining: Option<Thread>,
}

impl<R> Default for Landing<R> {
    fn default() -> Self {
        Self {
            answer: None,
            joining: None,
        }
    }
}

impl<R> Flight<R> {
    /// A flight whose job has yet to answer.
    fn pending() -> Arc<Self> {
        Arc::new(Self {
            finished: AtomicBool::new(false),
            stop: StopWord::default(),
            landing: Mutex::default(),
        })
    }

    /// A flight whose job has already answered `answer`.
    fn landed(answer: R) -> Arc<Self> {
        Arc::new(Self {
            finished: AtomicBool::new(true),
            stop: StopWord::default(),
            landing: Mutex::new(Landing {
                answer: Some(Ok(answer)),
                joining: None,
            }),
        })
    }

    fn landing(&self) -> std::sync::MutexGuard<'_, Landing<R>> {
        self.landing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for the job to finish, and takes what it answered.
    fn wait_for_answer(&self) -> R {
        {
            let mut landing = self.landing();
            if landing.answer.is_none() {
                landing.joining = Some(std::thread::current());
            }
        }
        wait_for(|| self.finished.load(Ordering::Acquire).then_some(()));
        self.take_answer()
    }

    fn take_answer(&self) -> R {
        tsan::acquire(&self.finished);
        match self.landing().answer.take().expect("a finished flight has its answer") {
            Ok(answer) => answer,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    /// Lands `answer`, and wakes the thread that waits for it, if one does. It marks the flight finished before it lets
    /// go of the landing, so a joiner that sees the answer there, and so does not wait to be woken, sees it finished.
    fn land(&self, answer: std::thread::Result<R>) {
        let joining = {
            let mut landing = self.landing();
            landing.answer = Some(answer);
            tsan::release(&self.finished);
            self.finished.store(true, Ordering::Release);
            landing.joining.take()
        };
        if let Some(joining) = joining {
            joining.unpark();
        }
    }
}

/// What a job that flies answers, and the right the thread that submitted it spends to wait for it.
pub(crate) trait Flown {
    type JoinRight;
}

/// A job a stage thread runs beside the thread that submitted it, until that thread takes its answer in, which only it
/// does: the flight stays on its thread. The submitting thread never waits for a flight at the
/// top of its event loop, and waits for one elsewhere only by spending the right to.
pub(crate) struct InFlight<R> {
    flight: Arc<Flight<R>>,
    /// The job, where the submitting thread may still take it back.
    reclaimable: Option<Reclaimable<FlightJob<R>>>,
    not_send_or_sync: PhantomData<*const ()>,
}

/// A submitted job, as the thread that submitted it may take it back.
pub(crate) type FlightJob<R> = Box<dyn FnOnce(&StopWord) -> R + Send>;

impl<R> InFlight<R> {
    /// A flight that has landed with `answer`, for a unit test, whose render states stay on the test's own thread.
    #[cfg(test)]
    pub(crate) fn landed(answer: R) -> Self {
        Self {
            flight: Flight::landed(answer),
            reclaimable: None,
            not_send_or_sync: PhantomData,
        }
    }

    /// Whether the job has finished, so that taking its answer in waits for nothing.
    pub(crate) fn has_finished(&self) -> bool {
        self.flight.finished.load(Ordering::Acquire)
    }

    /// What the job answered, where it has finished, or the flight, where it has not. Only the top of the event loop
    /// takes a flight in this way, between two tasks, and it never waits.
    pub(crate) fn try_take(self, _: &TaskBoundary) -> Result<R, Self> {
        if !self.has_finished() {
            return Err(self);
        }
        Ok(self.flight.take_answer())
    }

    /// Waits for the job to finish, spending `_right`, and answers what it answered. The job hears the stop word first.
    pub(crate) fn join(self, _right: R::JoinRight) -> R
    where
        R: Flown,
    {
        self.say_stop();
        self.flight.wait_for_answer()
    }

    /// Waits for the job as [`Self::join`] does, but has it run to its end: it hears no stop word.
    pub(crate) fn join_whole(self, _right: R::JoinRight) -> R
    where
        R: Flown,
    {
        self.flight.wait_for_answer()
    }

    /// Takes the job back where it was submitted with [`StageThread::submit_reclaimable`] and the thread has not
    /// claimed it yet, for the submitting thread to run it itself. The flight never lands then, so its thread is told as
    /// it would be of a landing: what waits behind the flight on its event loop goes on only once that wakes.
    pub(crate) fn reclaim(&self) -> Option<FlightJob<R>> {
        let job = self.reclaimable.as_ref()?.reclaim()?;
        note_flight_finished();
        Some(job)
    }

    /// Tells the job that the thread that submitted it waits for it.
    fn say_stop(&self) {
        self.flight.stop.0.store(true, Ordering::Relaxed);
    }
}

impl StageThread {
    /// Submits `job` to this thread, as [`Self::submit`] does, but lends it the relay of its flight rather than landing
    /// what it answers: the job hands the relay on to the thread that answers, as the commit of a rendering update hands
    /// the frame it sampled on the Render thread to the Paint thread, which records it. The flight lands as the
    /// relay does.
    pub(crate) fn submit_relayed<R: Send + 'static>(&self, job: impl FnOnce(Relay<R>) + Send + 'static) -> InFlight<R> {
        let flight = Flight::pending();
        let relay = Relay(Some(Arc::clone(&flight)));
        // A job that panics drops the relay, which lands the panic.
        self.post(move || drop(std::panic::catch_unwind(AssertUnwindSafe(|| job(relay)))));
        InFlight {
            flight,
            reclaimable: None,
            not_send_or_sync: PhantomData,
        }
    }
}

/// What lands the flight of a relayed job, on whichever thread the job hands it on to. A relay dropped before it lands
/// lands a panic, so the thread that waits for the flight never waits for nothing.
pub(crate) struct Relay<R>(Option<Arc<Flight<R>>>);

impl<R: Send + 'static> Relay<R> {
    /// Hands `job` to `thread`, which runs it after the jobs handed to it before, and lands what it answers.
    pub(crate) fn hand_on(mut self, thread: &StageThread, job: impl FnOnce(&StopWord) -> R + Send + 'static) {
        let flight = self.0.take().expect("a relay lands once");
        thread.post(move || {
            let answer = std::panic::catch_unwind(AssertUnwindSafe(|| job(&flight.stop)));
            land_relayed(&flight, answer);
        });
    }

    /// Lands `answer` right here.
    pub(crate) fn land(mut self, answer: R) {
        land_relayed(&self.0.take().expect("a relay lands once"), Ok(answer));
    }
}

impl<R> Drop for Relay<R> {
    fn drop(&mut self) {
        if let Some(flight) = self.0.take() {
            land_relayed(&flight, Err(Box::new("a relayed job dropped its relay")));
        }
    }
}

/// Lands `answer` in `flight`, and has the thread that submitted the job take it in, as a submitted job's.
fn land_relayed<R>(flight: &Flight<R>, answer: std::thread::Result<R>) {
    flight.land(answer);
    note_flight_finished();
}

fn note_flight_finished() {
    if let Some(finished) = FLIGHT_FINISHED.get() {
        finished();
    }
}

/// A job a stage thread runs beside a value another thread holds, which owns it: its answer rides with the value, and
/// whichever thread holds the value then waits for it, as the recording of the frame a clock tick presents rides with
/// the lane beside the next tick. The job hears no stop word, and nothing wakes the host's event loop for it.
pub(crate) struct Riding<R> {
    flight: Arc<Flight<R>>,
}

impl StageThread {
    /// Hands `job` to this thread, which runs it after the jobs handed to it before, beside whoever holds the ride.
    pub(crate) fn ride<R: Send + 'static>(&self, job: impl FnOnce() -> R + Send + 'static) -> Riding<R> {
        let flight = Flight::pending();
        let landing = Arc::clone(&flight);
        self.post(move || landing.land(std::panic::catch_unwind(AssertUnwindSafe(job))));
        Riding { flight }
    }
}

impl<R: Flown> Riding<R> {
    /// A ride whose job has already answered `answer`.
    pub(crate) fn landed(answer: R) -> Self {
        Self {
            flight: Flight::landed(answer),
        }
    }

    /// Waits for the job to finish, spending `_right`, and answers what it answered. A ride answers once: the holder
    /// puts a new ride in its place.
    pub(crate) fn take(&mut self, _right: R::JoinRight) -> R {
        self.flight.wait_for_answer()
    }
}

/// Waits until `ready` answers something, sleeping until woken. The other side of the hand-off makes `ready` answer
/// before it wakes the calling thread, and knows to wake it before the calling thread first asks `ready`, so the wake
/// is never lost: a thread woken before it sleeps does not sleep.
fn wait_for<T>(mut ready: impl FnMut() -> Option<T>) -> T {
    loop {
        if let Some(value) = ready() {
            return value;
        }
        std::thread::park();
    }
}

static RENDER_THREAD: OnceLock<StageThread> = OnceLock::new();

/// The Render thread, which runs the jobs on every document's render state that the host does not run itself.
pub(crate) fn render_thread() -> &'static StageThread {
    RENDER_THREAD.get_or_init(|| {
        StageThread::spawn(
            "Render",
            crate::render_state::release_unused_memory_of_style_layout_threads,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn test_thread() -> &'static StageThread {
        static THREAD: OnceLock<StageThread> = OnceLock::new();
        THREAD.get_or_init(|| StageThread::spawn("Test", || {}))
    }

    impl Flown for std::thread::ThreadId {
        type JoinRight = ();
    }

    impl Flown for u32 {
        type JoinRight = ();
    }

    impl Flown for usize {
        type JoinRight = ();
    }

    #[test]
    fn a_job_runs_on_the_stage_thread() {
        assert_eq!(
            test_thread().run(|| std::thread::current().id()),
            test_thread().thread.id()
        );
        assert!(
            test_thread().run(|| test_thread().is_current()),
            "the thread knows itself"
        );
        assert!(!test_thread().is_current());
    }

    #[test]
    fn a_job_borrows_from_the_frame_that_waits_for_it() {
        let mut written = Vec::new();
        let read = [1, 2, 3];
        let sum = test_thread().run(|| {
            written.extend_from_slice(&read);
            read.iter().sum::<i32>()
        });
        assert_eq!(sum, 6);
        assert_eq!(written, read);
    }

    #[test]
    fn a_job_handed_from_the_stage_thread_runs_right_there() {
        let nested = test_thread().run(|| test_thread().run(|| std::thread::current().id()));
        assert_eq!(nested, test_thread().thread.id());
    }

    #[test]
    fn jobs_from_many_threads_each_run_once() {
        let sums: Vec<u64> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..4u64)
                .map(|index| scope.spawn(move || (0..200).map(|step| test_thread().run(move || index * step)).sum()))
                .collect();
            threads
                .into_iter()
                .map(|thread| thread.join().unwrap_or_default())
                .collect()
        });
        assert_eq!(sums, [0, 19_900, 39_800, 59_700]);
    }

    #[test]
    fn a_posted_job_runs_before_the_jobs_handed_after_it() {
        let ran = Arc::new(AtomicUsize::new(0));
        let posted = Arc::clone(&ran);
        test_thread().post(move || {
            posted.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(test_thread().run(|| ran.load(Ordering::Relaxed)), 1);
    }

    #[test]
    fn a_reclaimed_job_runs_nothing_and_counts_as_run() {
        let (open, wait) = gate();
        test_thread().post(wait);
        let ran = Arc::new(AtomicUsize::new(0));
        let job_ran = Arc::clone(&ran);
        let job = test_thread().post_reclaimable(7_usize, move |mut claim| {
            if let Some(payload) = claim.claim() {
                job_ran.fetch_add(payload, Ordering::Relaxed);
            }
        });
        assert!(!job.is_taken());
        assert_eq!(job.reclaim(), Some(7));
        assert_eq!(job.reclaim(), None, "a payload is taken once");
        open.store(true, Ordering::Release);
        test_thread().run(|| ());
        assert_eq!(ran.load(Ordering::Relaxed), 0);
        assert!(test_thread().ran_every_job_handed_from_here());
    }

    #[test]
    fn a_submitted_job_taken_back_runs_where_it_is_taken() {
        let (open, wait) = gate();
        test_thread().post(wait);
        let flight = test_thread().submit_reclaimable(|stop| stop.is_said(), |job| job());
        let job = flight.reclaim().expect("the thread has not begun the job");
        assert!(flight.reclaim().is_none(), "a job is taken back once");
        assert!(job(&StopWord::said()));
        open.store(true, Ordering::Release);
        test_thread().run(|| ());
        assert!(!flight.has_finished(), "a job taken back never lands");
        assert!(test_thread().ran_every_job_handed_from_here());

        let flight = test_thread().submit_reclaimable(|_| 5_u32, |job| job());
        test_thread().run(|| ());
        assert!(flight.reclaim().is_none(), "the thread claimed the job");
        assert_eq!(flight.join(()), 5);
    }

    #[test]
    fn a_claimed_job_cannot_be_reclaimed() {
        let ran = Arc::new(AtomicUsize::new(0));
        let job_ran = Arc::clone(&ran);
        let job = test_thread().post_reclaimable(3_usize, move |mut claim| {
            if let Some(payload) = claim.claim() {
                job_ran.fetch_add(payload, Ordering::Relaxed);
            }
        });
        test_thread().run(|| ());
        assert!(job.is_taken());
        assert_eq!(job.reclaim(), None);
        assert_eq!(ran.load(Ordering::Relaxed), 3);
        assert!(test_thread().ran_every_job_handed_from_here());
    }

    #[test]
    fn a_thread_knows_whether_only_claimed_jobs_it_handed_are_unfinished() {
        let (claimed, wait_for_claim) = gate();
        let (open, wait) = gate();
        let job = test_thread().post_reclaimable((), move |mut claim| {
            if claim.claim().is_some() {
                claimed.store(true, Ordering::Release);
                wait();
            }
        });
        wait_for_claim();
        assert!(job.is_taken());
        assert!(!test_thread().ran_every_job_handed_from_here());
        assert!(
            test_thread().only_claimed_jobs_unfinished_from_here(),
            "the job claimed its payload"
        );
        test_thread().post(|| ());
        assert!(
            !test_thread().only_claimed_jobs_unfinished_from_here(),
            "a posted job waits behind the claimed one"
        );
        let flight = test_thread().submit_reclaimable(|_| 2_u32, |job| job());
        open.store(true, Ordering::Release);
        assert_eq!(flight.join(()), 2);
        test_thread().run(|| ());
        assert!(test_thread().only_claimed_jobs_unfinished_from_here());
        assert!(test_thread().ran_every_job_handed_from_here());
    }

    #[test]
    fn a_thread_knows_whether_the_jobs_it_handed_have_run() {
        let (open, wait) = gate();
        test_thread().post(wait);
        test_thread().post(|| ());
        assert!(
            !test_thread().ran_every_job_handed_from_here(),
            "a posted job waits behind the gate"
        );
        let other = std::thread::spawn(|| test_thread().ran_every_job_handed_from_here());
        assert!(
            other.join().unwrap_or_default(),
            "another thread handed the stage thread nothing"
        );
        open.store(true, Ordering::Release);
        while !test_thread().ran_every_job_handed_from_here() {
            std::thread::yield_now();
        }
        test_thread().post(|| ());
        test_thread().run(|| ());
        assert!(
            test_thread().ran_every_job_handed_from_here(),
            "a job the thread waited for ran after the jobs it handed before"
        );
        let (flight, parked) = test_thread().park(|_| 7u32);
        assert!(
            !test_thread().ran_every_job_handed_from_here(),
            "a parked job counts for the thread that made it"
        );
        let _ = std::thread::spawn(move || drop(parked)).join();
        assert_eq!(flight.join(()), 7);
        assert!(test_thread().ran_every_job_handed_from_here());
    }

    // NB: A build that aborts on a panic, as the browser's does, has nothing of this to test.
    #[cfg(panic = "unwind")]
    #[test]
    fn a_job_that_panics_panics_in_the_thread_that_waits_for_it() {
        let panicked = std::panic::catch_unwind(|| test_thread().run(|| panic!("the job panicked")));
        assert!(panicked.is_err());
        assert_eq!(test_thread().run(|| 7), 7, "the stage thread goes on");
    }

    /// A flag a submitted job waits for, so that a test sees it in flight.
    fn gate() -> (Arc<AtomicBool>, impl FnOnce() + Send + 'static) {
        let open = Arc::new(AtomicBool::new(false));
        let waits = Arc::clone(&open);
        (open, move || {
            while !waits.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
        })
    }

    #[test]
    fn a_submitted_job_runs_beside_the_thread_that_submitted_it() {
        let (open, wait) = gate();
        let mut flight = test_thread().submit(move |_| {
            wait();
            std::thread::current().id()
        });
        for _ in 0..3 {
            flight = match flight.try_take(&TaskBoundary::for_test()) {
                Ok(_) => panic!("a job that has not finished is not taken in"),
                Err(flight) => flight,
            };
        }
        open.store(true, Ordering::Release);
        let ran_on = flight.join(());
        assert_eq!(ran_on, test_thread().thread.id());
    }

    #[test]
    fn a_finished_flight_is_taken_in_at_a_task_boundary() {
        let flight = test_thread().submit(|_| 7);
        // A job handed after the flight runs after it.
        test_thread().run(|| ());
        assert!(flight.has_finished());
        assert!(matches!(flight.try_take(&TaskBoundary::for_test()), Ok(7)));
    }

    #[test]
    fn jobs_handed_while_the_thread_is_busy_run_in_the_order_they_were_handed() {
        let (open, wait) = gate();
        drop(test_thread().submit(move |_| wait()));
        let ran = Arc::new(AtomicUsize::new(0));
        let flights: Vec<_> = (0..8)
            .map(|_| {
                let ran = Arc::clone(&ran);
                test_thread().submit(move |_| ran.fetch_add(1, Ordering::Relaxed))
            })
            .collect();
        open.store(true, Ordering::Release);
        let order: Vec<_> = flights.into_iter().map(|flight| flight.join(())).collect();
        assert_eq!(order, (0..8).collect::<Vec<_>>());
    }

    // NB: A build that aborts on a panic, as the browser's does, has nothing of this to test.
    #[cfg(panic = "unwind")]
    #[test]
    fn a_submitted_job_that_panics_panics_where_it_is_taken_in() {
        let flight = test_thread().submit(|_| -> u32 { panic!("the job panicked") });
        let panicked = std::panic::catch_unwind(AssertUnwindSafe(|| flight.join(())));
        assert!(panicked.is_err());
        assert_eq!(test_thread().run(|| 7), 7, "the stage thread goes on");
    }

    #[test]
    fn a_flight_dropped_unjoined_lands_its_answer_on_the_stage_thread() {
        let (open, wait) = gate();
        let answer = Arc::new(());
        let held = Arc::clone(&answer);
        drop(test_thread().submit(move |_| {
            wait();
            held
        }));
        open.store(true, Ordering::Release);
        test_thread().run(|| ());
        assert_eq!(Arc::strong_count(&answer), 1, "the answer nobody took in is dropped");
    }

    impl Flown for bool {
        type JoinRight = ();
    }

    #[test]
    fn a_flight_hears_the_stop_word_its_join_says() {
        let (go, wait) = std::sync::mpsc::channel();
        let flight = test_thread().submit(move |stop| {
            wait.recv().ok();
            stop.is_said()
        });
        flight.say_stop();
        go.send(()).ok();
        assert!(flight.join(()));
        let unstopped = test_thread().submit(|stop| stop.is_said());
        test_thread().run(|| ());
        assert!(matches!(unstopped.try_take(&TaskBoundary::for_test()), Ok(false)));
    }

    #[test]
    fn a_relayed_job_lands_where_it_hands_its_relay_on() {
        let flight = test_thread().submit_relayed(|relay: Relay<u32>| {
            relay.hand_on(test_thread(), |_| 7);
        });
        assert_eq!(flight.join(()), 7);
        let landed_here = test_thread().submit_relayed(|relay: Relay<u32>| relay.land(3));
        assert_eq!(landed_here.join(()), 3);
    }

    // NB: A build that aborts on a panic, as the browser's does, has nothing of this to test.
    #[cfg(panic = "unwind")]
    #[test]
    fn a_relay_dropped_unlanded_lands_a_panic() {
        let flight = test_thread().submit_relayed(|relay: Relay<u32>| drop(relay));
        let panicked = std::panic::catch_unwind(AssertUnwindSafe(|| flight.join(())));
        assert!(panicked.is_err());
    }

    trait AmbiguousIfSend<A> {
        fn marker() {}
    }

    impl<T: ?Sized> AmbiguousIfSend<()> for T {}
    impl<T: ?Sized + Send> AmbiguousIfSend<u8> for T {}

    // Fails to compile, as the call is ambiguous, if a flight ever becomes Send.
    #[test]
    fn a_flight_stays_on_the_thread_that_submitted_it() {
        <InFlight<u32> as AmbiguousIfSend<_>>::marker();
    }
}
