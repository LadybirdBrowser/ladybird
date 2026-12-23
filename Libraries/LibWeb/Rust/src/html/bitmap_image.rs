/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The decoded image data of a raster image whose frame the main thread keeps: when its frame is discarded while it is
//! not in use and decoded again from the encoded data, and at which of the reduced sizes its draws need it.
//! https://html.spec.whatwg.org/multipage/images.html#img-req-data
//!
//! The cell of decoded image data that the image's clients and requests hold, see html::decoded_image, owns a
//! BitmapImage here. The decodes themselves are C++'s, which the policy here reaches through the web_html_bitmap_image_*
//! hooks.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::num::NonZeroU64;
use core::ops::Bound;
use core::ptr::NonNull;
use std::collections::{BTreeMap, HashMap};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

use libgfx_rust::image_frame::ImageFrameHandle;

use super::decoded_image::{DecodedImageKind, ImageClients, facts_of};
use crate::painting::record::image_draw_scales::ImageDrawScale;
use crate::render_state::DocumentId;

unsafe extern "C" {
    /// Moves the C++ ByteBuffer at `encoded_data` into one allocated with new for the caller to own, without the room
    /// past its bytes where it can let go of that room, and sets `capacity` to the bytes it then takes up.
    fn web_html_bitmap_image_take_encoded_data(encoded_data: *mut c_void, capacity: &mut usize) -> *mut c_void;
    /// Destroys a ByteBuffer that web_html_bitmap_image_take_encoded_data() made.
    fn web_html_bitmap_image_destroy_encoded_data(encoded_data: *mut c_void);
    /// Decodes the first frame of the encoded data at 1/`reduction_denominator` of the natural size while the caller
    /// waits, and returns it, with the id `id` where `keeps_id` is set, allocated with new for the caller to take over, or
    /// null if it could not be had at that size.
    fn web_html_bitmap_image_decode_synchronously(
        encoded_data: *const c_void,
        natural_width: i32,
        natural_height: i32,
        reduction_denominator: u8,
        keeps_id: bool,
        id: u64,
    ) -> *mut c_void;
    /// Starts decoding the encoded data at 1/`reduction_denominator` of the natural size, after which C++ calls
    /// rust_bitmap_image_did_decode() with `image`, a weak reference to the image that it hands back, and what the decode
    /// gave, which has the id `id` where `keeps_id` is set, and then `steps`, if any, with `cell`, a cell that it keeps
    /// alive until then.
    fn web_html_bitmap_image_decode(
        image: *const c_void,
        encoded_data: *const c_void,
        natural_width: i32,
        natural_height: i32,
        reduction_denominator: u8,
        keeps_id: bool,
        id: u64,
        cell: *mut c_void,
        steps: Option<unsafe extern "C" fn(*mut c_void)>,
    );
    /// Whether something other than the frame holds the pixels of the Gfx::DecodedImageFrame.
    fn web_html_bitmap_image_frame_pixels_are_held_elsewhere(frame: *const c_void) -> bool;
    /// (Re)starts the one timer of the images, which calls rust_bitmap_images_timer_fired() after the delay.
    fn web_html_bitmap_images_start_timer(delay_in_milliseconds: i64);
}

// NB: A page can hold on to many more images than it shows, e.g. a map that keeps the image of every tile it has
//     uploaded to a WebGL texture. Once the frames of images that can be decoded again add up to more than this, the
//     ones that have not been used for a while are discarded, least recently used first.
const DISCARDABLE_FRAME_BUDGET: usize = 16 * 1024 * 1024;
const FRAME_IDLE_TIME_BEFORE_DISCARD: Duration = Duration::from_secs(5);
// NB: Frames that something else holds may be let go of at any time, which nothing tells us about, so they are looked
//     at again after this long.
const HELD_FRAME_RECHECK_DELAY: Duration = Duration::from_secs(30);
// NB: Discarding a small frame saves little, so the encoded data of such an image is not kept, and it is always decoded
//     before it counts as loaded.
pub const MINIMUM_DISCARDABLE_FRAME_SIZE: usize = 32 * 1024;
// NB: Decoding again can fail for a while, e.g. while the image decoder is restarted, so it is tried again after this,
//     with the delay doubling after each failure, until it has failed this many times.
const DELAY_BEFORE_DECODING_AGAIN_AFTER_FAILURE: Duration = Duration::from_secs(1);
const MAX_FAILED_ATTEMPTS_TO_DECODE_AGAIN: u8 = 5;
// NB: An image drawn smaller than its frame is decoded smaller only once it has stayed so this long, so that an image
//     whose size changes back and forth, e.g. in a transition, or that a canvas reads the pixels of now and then, is
//     not decoded again for each change.
const DEFAULT_DELAY_BEFORE_DECODING_SMALLER: Duration = Duration::from_secs(5);
// NB: A frame is decoded at the largest reduction that still has a pixel for each device pixel it covers, with a little
//     slack so that an image drawn at about the size of a reduction is not decoded at twice its size.
const DEVICE_PIXELS_PER_FRAME_PIXEL_SLACK: f32 = 1.05;

/// The images of the main thread, which their timer, their discards and the scales their draws report reach.
struct Images {
    /// The images whose frames can be discarded and decoded again, by the serial of their last use, least recently
    /// used first.
    discardable_frames: BTreeMap<u64, Weak<BitmapImage>>,
    discardable_frame_bytes: usize,
    next_use_serial: u64,
    /// The images that are decoded for the recordings that draw them, by the id by which a recording reports how large
    /// it draws them.
    images_decoded_for_draws: HashMap<u64, Weak<BitmapImage>>,
    next_image_id: u64,
    /// How large the recording that each document took in last draws images, in order of image id.
    drawn_by_documents: HashMap<DocumentId, Arc<[ImageDrawScale]>>,
    decodes_in_flight: usize,
    delay_before_decoding_smaller: Duration,
    /// When the idle frames are next discarded, if they are to be.
    next_discard_of_idle_frames: Option<Instant>,
    /// The images whose decodes are held off, by when the hold ends and the serial of the hold.
    decode_again_deadlines: BTreeMap<(Instant, u64), Weak<BitmapImage>>,
    next_decode_again_serial: u64,
    /// When the timer fires next, if it runs.
    timer_deadline: Option<Instant>,
}

thread_local! {
    static IMAGES: RefCell<Images> = RefCell::new(Images {
        discardable_frames: BTreeMap::new(),
        discardable_frame_bytes: 0,
        next_use_serial: 1,
        images_decoded_for_draws: HashMap::new(),
        next_image_id: 1,
        drawn_by_documents: HashMap::new(),
        decodes_in_flight: 0,
        delay_before_decoding_smaller: DEFAULT_DELAY_BEFORE_DECODING_SMALLER,
        next_discard_of_idle_frames: None,
        decode_again_deadlines: BTreeMap::new(),
        next_decode_again_serial: 1,
        timer_deadline: None,
    });
}

fn with_images<R>(f: impl FnOnce(&mut Images) -> R) -> R {
    IMAGES.with(|images| f(&mut images.borrow_mut()))
}

/// The bytes the image was decoded from, a C++ ByteBuffer that this owns.
struct EncodedData {
    buffer: NonNull<c_void>,
    capacity: usize,
}

impl Drop for EncodedData {
    fn drop(&mut self) {
        // SAFETY: web_html_bitmap_image_take_encoded_data() made the buffer for this to own.
        unsafe { web_html_bitmap_image_destroy_encoded_data(self.buffer.as_ptr()) };
    }
}

/// The size of a frame decoded at 1/`denominator` of an image's size, rounded up as libjpeg rounds it.
fn reduced_size((width, height): (i32, i32), denominator: u8) -> (i32, i32) {
    let denominator = i32::from(denominator);
    // NB: The quotient is rounded up without adding to the size first, which could overflow.
    let ceil_div = |size: i32| size / denominator + i32::from(size % denominator > 0);
    (ceil_div(width), ceil_div(height))
}

fn reduction_denominator_for_draws_at(device_pixels_per_image_pixel: f32) -> u8 {
    [8u8, 4, 2]
        .into_iter()
        .find(|&denominator| {
            device_pixels_per_image_pixel * f32::from(denominator) <= DEVICE_PIXELS_PER_FRAME_PIXEL_SLACK
        })
        .unwrap_or(1)
}

/// The denominator of the reduction that decodes an image of the natural size to a frame of the frame size.
fn reduction_denominator_giving(frame_size: (i32, i32), natural_size: (i32, i32)) -> Option<u8> {
    [1u8, 2, 4, 8]
        .into_iter()
        .find(|&denominator| reduced_size(natural_size, denominator) == frame_size)
}

/// What holds a decode off.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DecodeAgainHold {
    /// A decode failed, and is tried again once the hold ends.
    BackOffAfterFailedDecode,
    /// The image is drawn smaller than its frame, and is decoded smaller once the hold ends.
    WaitBeforeDecodingSmaller,
}

pub struct BitmapImage {
    /// The clients of the image data that owns this.
    clients: Rc<ImageClients>,
    this: Weak<BitmapImage>,
    frame: RefCell<Option<ImageFrameHandle>>,
    natural_size: (i32, i32),
    /// The frame is the image decoded at 1/reduction_denominator of its natural size.
    reduction_denominator: Cell<u8>,
    /// The reduction the image's draws and reads last wanted, which it is decoded at while that is not the frame's.
    wanted_reduction_denominator: Cell<u8>,
    can_decode_at_reduced_sizes: bool,
    is_decoding: Cell<bool>,
    /// With the encoded data the image was decoded from, the decoded frame may be discarded while it is not in use and
    /// decoded again when it is needed.
    encoded_data: RefCell<Option<EncodedData>>,
    /// The id of the last frame the image had, or 0 before it had any.
    frame_id: Cell<u64>,
    /// The id by which a recording reports how large it draws the image, or 0 for an image that is not decoded for the
    /// recordings that draw it: one that cannot be decoded again, or whose draws nothing reports.
    image_id: u64,
    last_used: Cell<Instant>,
    failed_attempts_to_decode_again: Cell<u8>,
    /// Holds a decode off: after one failed, and while an image drawn smaller than its frame waits to be decoded
    /// smaller. Has the key of the image in the decode again deadlines.
    decode_again_hold: Cell<Option<(DecodeAgainHold, (Instant, u64))>>,
    /// The key of the image in the discardable frames, while it is there.
    discardable_frame_serial: Cell<Option<u64>>,
    /// Set once the image data that owns the image is finalized, after which a decode that ends before the image is
    /// swept leaves it alone.
    is_finalized: Cell<bool>,
}

impl BitmapImage {
    fn has_encoded_data(&self) -> bool {
        self.encoded_data.borrow().is_some()
    }

    fn can_be_decoded_at_other_sizes(&self) -> bool {
        self.can_decode_at_reduced_sizes && self.has_encoded_data()
    }

    fn encoded_data_pointer(&self) -> *const c_void {
        self.encoded_data
            .borrow()
            .as_ref()
            .map_or(core::ptr::null(), |data| data.buffer.as_ptr().cast_const())
    }

    fn frame_size_in_bytes(&self) -> usize {
        self.frame.borrow().as_ref().map_or(0, ImageFrameHandle::size_in_bytes)
    }

    fn leave_discardable_frames(&self) {
        let Some(serial) = self.discardable_frame_serial.take() else {
            return;
        };
        let size = self.frame_size_in_bytes();
        with_images(|images| {
            images.discardable_frames.remove(&serial);
            images.discardable_frame_bytes -= size;
        });
    }

    /// Puts the image at the end of the discardable frames, which keeps them in order of last use.
    fn enter_discardable_frames(&self, size: usize) -> bool {
        with_images(|images| {
            let serial = images.next_use_serial;
            images.next_use_serial += 1;
            images.discardable_frames.insert(serial, self.this.clone());
            images.discardable_frame_bytes += size;
            self.discardable_frame_serial.set(Some(serial));
            images.discardable_frame_bytes > DISCARDABLE_FRAME_BUDGET
        })
    }

    fn did_decode_frame(&self) {
        debug_assert!(self.frame.borrow().is_some());
        debug_assert!(self.discardable_frame_serial.get().is_none());
        if self.enter_discardable_frames(self.frame_size_in_bytes()) {
            schedule_discard_of_idle_frames(FRAME_IDLE_TIME_BEFORE_DISCARD);
        }
    }

    /// Whether the recording that a document took in last draws the image.
    fn is_drawn(&self) -> bool {
        with_images(|images| {
            images.drawn_by_documents.values().any(|drawn| {
                drawn
                    .binary_search_by_key(&self.image_id, |scale| scale.image_id.get())
                    .is_ok()
            })
        })
    }

    /// Counts the end of the draws of the image as a use of its frame, which is discarded once it is idle from now on.
    fn is_no_longer_drawn(&self) {
        self.last_used.set(Instant::now());
        if self.discardable_frame_serial.get().is_some() {
            self.leave_discardable_frames();
            self.did_decode_frame();
        }
    }

    /// Whether discarding the frame would save nothing, as something needs it or holds its pixels.
    fn frame_is_held(&self) -> bool {
        let may_render = self.clients.have_clients_that_may_render();
        // NB: The clients that would paint the image hold its frame, which they let go of as it is discarded. They are
        //     off screen while no recording draws the image, and have it decoded again once one does.
        if self.image_id != 0 && may_render {
            return self.is_drawn();
        }
        // NB: The frame of an image that may be painted is needed by the next paint, which would decode it again. Pixels
        //     that something else still holds, e.g. a display list or a pending texture upload, would stay in memory.
        may_render
            || self.frame.borrow().as_ref().is_some_and(|frame| {
                // SAFETY: The image keeps its frame alive for the call.
                unsafe { web_html_bitmap_image_frame_pixels_are_held_elsewhere(frame.as_raw()) }
            })
    }

    fn discard_frame(&self) {
        debug_assert!(self.discardable_frame_serial.get().is_some());
        self.leave_discardable_frames();
        self.frame.replace(None);
        // NB: A frame that is not in use is not decoded at another size either.
        self.wanted_reduction_denominator.set(self.reduction_denominator.get());
        self.stop_decode_again_hold();
        // NB: An image that is not decoded for the recordings that draw it is decoded as its clients paint it.
        if self.image_id != 0 {
            self.clients.notify();
        }
    }

    /// The frame the image has, or null.
    fn frame_if_any(&self) -> *const c_void {
        self.frame
            .borrow()
            .as_ref()
            .map_or(core::ptr::null(), ImageFrameHandle::as_raw)
    }

    /// The frame of the image, which is decoded while the caller waits if the image has none.
    fn ensure_frame(&self) -> *const c_void {
        if !self.has_encoded_data() {
            return self.frame_if_any();
        }

        self.last_used.set(Instant::now());

        if let Some(frame) = self.frame.borrow().as_ref().map(ImageFrameHandle::as_raw) {
            // NB: Move the frame to the end of the list, which keeps the list in order of last use.
            self.leave_discardable_frames();
            self.enter_discardable_frames(self.frame_size_in_bytes());
            return frame;
        }

        // NB: A decode that failed is not tried again until the hold ends, so that a frame that cannot be had for a
        //     while does not cost a synchronous decode request on each use.
        if self.is_waiting_after_failed_decode() {
            return core::ptr::null();
        }

        // NB: The pixels are those of the discarded frame, if there was one, so the frame keeps its id, by which caches may
        //     still hold it.
        let id_to_keep = Some(self.frame_id.get()).filter(|&id| id != 0);
        let Some(frame) = self.decode_frame_synchronously_at(self.reduction_denominator.get(), id_to_keep) else {
            return core::ptr::null();
        };
        self.frame_id.set(frame.id());
        self.failed_attempts_to_decode_again.set(0);
        let raw = frame.as_raw();
        self.frame.replace(Some(frame));
        self.did_decode_frame();
        // NB: A client may have found the image without its frame, and may be waiting for a decode that now has nothing to
        //     add.
        self.clients.notify_later();
        raw
    }

    fn decode_frame_synchronously_at(
        &self,
        reduction_denominator: u8,
        id_to_keep: Option<u64>,
    ) -> Option<ImageFrameHandle> {
        // SAFETY: The encoded data is live for the call, which copies what it needs of it.
        let raw = unsafe {
            web_html_bitmap_image_decode_synchronously(
                self.encoded_data_pointer(),
                self.natural_size.0,
                self.natural_size.1,
                reduction_denominator,
                id_to_keep.is_some(),
                id_to_keep.unwrap_or(0),
            )
        };
        // SAFETY: C++ allocated the frame with new for this to take over.
        let frame = (!raw.is_null()).then(|| unsafe { ImageFrameHandle::adopt(raw) });
        if frame.is_none() {
            self.did_fail_to_decode_again();
        }
        frame
    }

    /// A frame at another size than the one it replaces gets an id of its own: what was made from the old frame names it
    /// by its id, and is made again from the new one.
    fn replace_frame(&self, frame: ImageFrameHandle, reduction_denominator: u8) {
        self.leave_discardable_frames();
        self.frame_id.set(frame.id());
        self.frame.replace(Some(frame));
        self.reduction_denominator.set(reduction_denominator);
        self.failed_attempts_to_decode_again.set(0);
        // NB: The frame is now of the size wanted, so there is nothing left to wait for.
        self.stop_decode_again_hold();
        self.last_used.set(Instant::now());
        if self.has_encoded_data() {
            self.did_decode_frame();
        }
        // NB: The frame may be replaced while it is being painted or read from script, which is no time for its clients
        //     to start over, so they are told once that is done.
        self.clients.notify_later();
    }

    fn was_drawn_at(&self, device_pixels_per_image_pixel: f32) {
        if !self.has_encoded_data() {
            return;
        }
        let reduction_denominator = if self.can_decode_at_reduced_sizes {
            reduction_denominator_for_draws_at(device_pixels_per_image_pixel)
        } else {
            1
        };
        // NB: Nothing shows for an image without a frame, so it does not wait to be decoded, however small it is drawn.
        if !self.has_frame() {
            self.wanted_reduction_denominator.set(reduction_denominator);
            self.decode_at_wanted_size();
            return;
        }
        let delay_before_decoding_smaller = with_images(|images| images.delay_before_decoding_smaller);
        let waits_before_decoding_smaller =
            reduction_denominator > self.reduction_denominator.get() && !delay_before_decoding_smaller.is_zero();
        // NB: An image that is drawn smaller again while it waits to be decoded smaller is decoded at the size the
        //     largest of those draws needs, once the wait that began with the first of them ends.
        if waits_before_decoding_smaller && self.hold() == Some(DecodeAgainHold::WaitBeforeDecodingSmaller) {
            self.wanted_reduction_denominator
                .set(self.wanted_reduction_denominator.get().min(reduction_denominator));
            return;
        }
        self.wanted_reduction_denominator.set(reduction_denominator);
        // NB: A decode that failed is not tried again until the hold ends, whatever size is wanted by then, so that a
        //     page that paints often can't use the attempts up while the decoder is out for a moment.
        if self.is_waiting_after_failed_decode() {
            return;
        }
        if waits_before_decoding_smaller {
            self.start_decode_again_hold(
                DecodeAgainHold::WaitBeforeDecodingSmaller,
                delay_before_decoding_smaller,
            );
            return;
        }
        // NB: Any other draw ends a wait to decode the image smaller.
        self.stop_decode_again_hold();
        self.decode_at_wanted_size();
    }

    fn decode_at_wanted_size(&self) {
        let reduction_denominator = self.wanted_reduction_denominator.get();
        if (self.has_frame() && reduction_denominator == self.reduction_denominator.get())
            || self.is_decoding.get()
            || !self.has_encoded_data()
            || self.hold().is_some()
        {
            return;
        }
        self.start_decode(core::ptr::null_mut(), None);
    }

    /// Decodes the image if it has no frame, and runs `steps` with `cell` once that ended. Answers whether it does, which
    /// it cannot without the image's encoded data.
    ///
    /// # Safety
    ///
    /// `cell` must be a live cell, which `steps` must take.
    pub unsafe fn decode_and_then(&self, cell: *mut c_void, steps: unsafe extern "C" fn(*mut c_void)) -> bool {
        if !self.has_encoded_data() {
            return false;
        }
        self.stop_decode_again_hold();
        self.start_decode(cell, Some(steps));
        true
    }

    pub fn has_frame(&self) -> bool {
        self.frame.borrow().is_some()
    }

    /// Starts decoding the image at the size wanted.
    fn start_decode(&self, cell: *mut c_void, steps: Option<unsafe extern "C" fn(*mut c_void)>) {
        let reduction_denominator = self.wanted_reduction_denominator.get();
        self.is_decoding.set(true);
        with_images(|images| images.decodes_in_flight += 1);
        // NB: The frame shown meanwhile is the one the image has, so the decode does not hold the image alive.
        // SAFETY: The decode copies the encoded data before it returns, and hands the weak reference back.
        unsafe {
            web_html_bitmap_image_decode(
                Weak::into_raw(self.this.clone()).cast(),
                self.encoded_data_pointer(),
                self.natural_size.0,
                self.natural_size.1,
                reduction_denominator,
                // NB: The pixels are those of the discarded frame, if there was one, whose id caches may still hold.
                reduction_denominator == self.reduction_denominator.get() && self.frame_id.get() != 0,
                self.frame_id.get(),
                cell,
                steps,
            );
        }
    }

    fn did_decode(&self, reduction_denominator: u8, frame: Option<ImageFrameHandle>) {
        self.is_decoding.set(false);
        // NB: The draws and reads of the image may want another size by now, or the image may have this one already. A
        //     frame of any size is better than none, though.
        if self.has_frame()
            && (reduction_denominator != self.wanted_reduction_denominator.get()
                || reduction_denominator == self.reduction_denominator.get())
        {
            self.decode_at_wanted_size();
            return;
        }
        match frame {
            Some(frame) => {
                self.replace_frame(frame, reduction_denominator);
                // NB: Nothing is painted or read as a decode ends, so the clients need not wait to be told.
                self.clients.notify();
                self.decode_at_wanted_size();
            }
            None => self.did_fail_to_decode_again(),
        }
    }

    fn did_fail_to_decode_again(&self) {
        let failed_attempts = self.failed_attempts_to_decode_again.get() + 1;
        self.failed_attempts_to_decode_again.set(failed_attempts);
        if failed_attempts >= MAX_FAILED_ATTEMPTS_TO_DECODE_AGAIN {
            self.give_up_decoding_again();
            return;
        }
        self.start_decode_again_hold(
            DecodeAgainHold::BackOffAfterFailedDecode,
            DELAY_BEFORE_DECODING_AGAIN_AFTER_FAILURE * (1 << (failed_attempts - 1)),
        );
    }

    fn hold(&self) -> Option<DecodeAgainHold> {
        self.decode_again_hold.get().map(|(hold, _)| hold)
    }

    fn is_waiting_after_failed_decode(&self) -> bool {
        self.hold() == Some(DecodeAgainHold::BackOffAfterFailedDecode)
    }

    fn start_decode_again_hold(&self, hold: DecodeAgainHold, delay: Duration) {
        self.stop_decode_again_hold();
        let deadline = Instant::now() + delay;
        let key = with_images(|images| {
            let key = (deadline, images.next_decode_again_serial);
            images.next_decode_again_serial += 1;
            images.decode_again_deadlines.insert(key, self.this.clone());
            key
        });
        self.decode_again_hold.set(Some((hold, key)));
        schedule_timer_for(deadline);
    }

    fn stop_decode_again_hold(&self) {
        if let Some((_, key)) = self.decode_again_hold.take() {
            with_images(|images| images.decode_again_deadlines.remove(&key));
        }
    }

    fn decode_again_hold_ended(&self) {
        self.decode_again_hold.set(None);
        // NB: An image that is not decoded for the recordings that draw it is decoded as it is painted, so it tells its
        //     clients it may be, which makes a client that paints it paint again.
        if !self.has_frame() && self.image_id == 0 {
            self.clients.notify();
        } else {
            self.decode_at_wanted_size();
        }
    }

    fn give_up_decoding_again(&self) {
        // NB: Without its encoded data, the image is one whose frame cannot be decoded again, and it no longer keeps data
        //     it cannot use.
        self.leave_discardable_frames();
        self.encoded_data.replace(None);
        self.wanted_reduction_denominator.set(self.reduction_denominator.get());
        self.stop_decode_again_hold();
    }

    /// The id by which a recording reports how large it draws the image, or 0.
    pub(crate) fn image_id(&self) -> u64 {
        self.image_id
    }

    /// The frame to paint the image with, which may be smaller than the image, or null while it has none. The recording
    /// that would draw the image then reports so, which has it decoded.
    pub(crate) fn frame_to_paint(&self) -> *const c_void {
        if self.image_id == 0 {
            return self.ensure_frame();
        }
        self.frame_if_any()
    }

    /// Decodes the image while the caller waits if it has no frame, for a painting that cannot wait for it, and answers
    /// whether the clients have a frame to paint that they did not know of.
    fn decode_for_painting_that_cannot_wait(&self) -> bool {
        if self.frame.borrow().is_some() {
            // NB: A decode may have ended just now, which the clients are yet to be told of.
            if !self.clients.notification_is_due() {
                return false;
            }
        } else if self.ensure_frame().is_null() {
            return false;
        }
        self.clients.notify();
        true
    }

    /// The frame at the image's full size, for whatever reads the image's own pixels, e.g. a canvas it is drawn into, or
    /// none if the image cannot be had at that size.
    fn default_frame(&self) -> *const c_void {
        // NB: An image whose pixels are read is kept at its full size until it is drawn small again after that.
        self.wanted_reduction_denominator.set(1);
        if self.reduction_denominator.get() == 1 {
            return self.ensure_frame();
        }

        // NB: Whatever reads the image's pixels is waiting for them, so the image is decoded at its full size right
        //     away. The reduced frame has too few pixels for it, so an image that cannot be had at full size has no
        //     default frame.
        if !self.can_be_decoded_at_other_sizes() || self.is_waiting_after_failed_decode() {
            return core::ptr::null();
        }
        let Some(frame) = self.decode_frame_synchronously_at(1, None) else {
            return core::ptr::null();
        };
        let raw = frame.as_raw();
        self.replace_frame(frame, 1);
        raw
    }

    /// The color of the image's one pixel, as a Gfx::Color has it, if it has just the one.
    pub(crate) fn color_if_single_pixel_bitmap(&self) -> Option<u32> {
        if self.natural_size != (1, 1) {
            return None;
        }
        if self.ensure_frame().is_null() {
            return None;
        }
        let frame = self.frame.borrow();
        let frame = frame.as_ref()?;
        // SAFETY: The frame keeps its pixels mapped, and has at least one.
        let pixel = unsafe { frame.pixels().cast::<u32>().as_ptr().read_unaligned() };
        let swap_red_and_blue =
            |pixel: u32| (pixel & 0xff00_ff00) | ((pixel & 0x00ff_0000) >> 16) | ((pixel & 0xff) << 16);
        const BGRX8888: i32 = 1;
        const BGRA8888: i32 = 2;
        const RGBX8888: i32 = 3;
        const RGBA8888: i32 = 4;
        let argb = match frame.bitmap_format_value() {
            BGRX8888 => pixel | 0xff00_0000,
            BGRA8888 => pixel,
            RGBX8888 => swap_red_and_blue(pixel | 0xff00_0000),
            RGBA8888 => swap_red_and_blue(pixel),
            _ => return None,
        };
        // NB: The color fills the background like any other color, which applies its alpha, so the pixel of a
        //     premultiplied bitmap is unpremultiplied first.
        const PREMULTIPLIED: i32 = 0;
        let alpha = argb >> 24;
        if frame.alpha_type_value() != PREMULTIPLIED || alpha == 255 {
            return Some(argb);
        }
        if alpha == 0 {
            return Some(0);
        }
        let unpremultiplied = |shift: u32| ((((argb >> shift) & 0xff) * 255 + alpha / 2) / alpha).min(255) << shift;
        Some((alpha << 24) | unpremultiplied(16) | unpremultiplied(8) | unpremultiplied(0))
    }

    pub fn external_memory_size(&self) -> usize {
        let encoded = self.encoded_data.borrow().as_ref().map_or(0, |data| data.capacity);
        encoded.saturating_add(self.frame_size_in_bytes())
    }

    pub fn finalize(&self) {
        self.is_finalized.set(true);
        // NB: Clients that die along with the image data cannot unregister from it, since their weak pointers to it are
        //     cleared first. So the image data leaves the list now, before a discard can look at those clients, instead
        //     of when it is swept.
        self.leave_discardable_frames();
        self.stop_decode_again_hold();
        if self.image_id != 0 {
            with_images(|images| images.images_decoded_for_draws.remove(&self.image_id));
        }
    }
}

/// Starts the timer for `deadline`, unless it fires sooner already.
fn schedule_timer_for(deadline: Instant) {
    let starts = with_images(|images| {
        if images
            .timer_deadline
            .is_some_and(|timer_deadline| timer_deadline <= deadline)
        {
            return false;
        }
        images.timer_deadline = Some(deadline);
        true
    });
    if starts {
        let delay = deadline.saturating_duration_since(Instant::now());
        // NB: Rounded up, so that the timer does not fire before the deadline.
        let milliseconds = i64::try_from(delay.as_nanos().div_ceil(1_000_000)).unwrap_or(i64::MAX);
        // SAFETY: Nothing is lent.
        unsafe { web_html_bitmap_images_start_timer(milliseconds) };
    }
}

fn schedule_discard_of_idle_frames(delay: Duration) {
    let deadline = Instant::now() + delay;
    // NB: A discard that is due sooner than the one already scheduled takes its place.
    let schedules = with_images(|images| {
        if images.next_discard_of_idle_frames.is_some_and(|next| next <= deadline) {
            return false;
        }
        images.next_discard_of_idle_frames = Some(deadline);
        true
    });
    if schedules {
        schedule_timer_for(deadline);
    }
}

/// Discards the frames that nothing needs and that have not been used for `idle_time`, least recently used first, until
/// the frames that can be discarded take up no more than `budget`, and answers how many it discarded.
fn discard_idle_frames(budget: usize, idle_time: Duration) -> usize {
    let now = Instant::now();
    let mut discarded = 0;
    let mut time_until_next_frame_is_idle = None;
    let mut has_held_frames = false;
    // NB: The candidates are read one at a time, from the least recently used on, so that a scan that discards
    //     nothing looks at one frame only. The list of images is not borrowed while a candidate is looked at, as that
    //     calls C++ and discarding a frame changes the list.
    let mut after_use_serial = None;
    loop {
        let candidate = with_images(|images| {
            if images.discardable_frame_bytes <= budget {
                return None;
            }
            let lower_bound = after_use_serial.map_or(Bound::Unbounded, Bound::Excluded);
            images
                .discardable_frames
                .range((lower_bound, Bound::Unbounded))
                .next()
                .map(|(&use_serial, image)| (use_serial, image.upgrade()))
        });
        let Some((use_serial, image)) = candidate else {
            break;
        };
        after_use_serial = Some(use_serial);
        let Some(image) = image else {
            continue;
        };
        // NB: The list is in order of last use, so once a frame is in use, all the frames after it are as well.
        let time_since_last_use = now.saturating_duration_since(image.last_used.get());
        if time_since_last_use < idle_time {
            time_until_next_frame_is_idle = Some(idle_time - time_since_last_use);
            break;
        }
        if image.frame_is_held() {
            has_held_frames = true;
            continue;
        }
        image.discard_frame();
        discarded += 1;
    }
    if with_images(|images| images.discardable_frame_bytes <= DISCARDABLE_FRAME_BUDGET) {
        return discarded;
    }
    if let Some(delay) = time_until_next_frame_is_idle {
        schedule_discard_of_idle_frames(delay);
    } else if has_held_frames {
        schedule_discard_of_idle_frames(HELD_FRAME_RECHECK_DELAY);
    }
    discarded
}

/// The image that the C++ HTML::DecodedImageData `image_data` holds, if it is a raster image whose frame the main thread
/// keeps.
///
/// # Safety
///
/// `image_data` must be live decoded image data, which stays live for `'a`, and the call must be made on the main thread.
pub unsafe fn bitmap_image_of<'a>(image_data: NonNull<c_void>) -> Option<&'a BitmapImage> {
    // SAFETY: Guaranteed by the caller.
    let facts = unsafe { facts_of(image_data) };
    // SAFETY: The content of a raster image is its BitmapImage, which the image data keeps alive.
    (facts.kind == DecodedImageKind::Bitmap).then(|| unsafe { &*facts.content.cast::<BitmapImage>() })
}

/// Makes the image of decoded image data with the clients, which shows `frame`, the first of the `frame_count` frames the
/// decoder gave, of an image of the natural size the decoder gave, and answers it with its natural size. The frame is null
/// for a still image that is yet to be decoded, at 1/`first_reduction_denominator` of its size unless a recording draws it
/// before that.
///
/// With the encoded data at `encoded_data`, which the image takes where it can discard its frame and decode it again, the
/// frame of an image that can be decoded at reduced sizes may be smaller than the image's natural size, and is then
/// decoded again at its full size when that is needed. `draws_are_reported` tells whether the recordings that draw the
/// image report so, which have it decoded again.
///
/// # Safety
///
/// The frame must be null or live, the encoded data must be a C++ ByteBuffer that nothing reads after the call, and the call
/// must be made on the main thread.
#[allow(clippy::too_many_arguments)]
pub unsafe fn create(
    clients: Rc<ImageClients>,
    frame: *const c_void,
    frame_count: usize,
    natural_width: i32,
    natural_height: i32,
    can_decode_at_reduced_sizes: bool,
    first_reduction_denominator: u8,
    draws_are_reported: bool,
    encoded_data: *mut c_void,
    encoded_data_size: usize,
) -> (Rc<BitmapImage>, (i32, i32)) {
    // SAFETY: Guaranteed by the caller.
    let frame = (!frame.is_null()).then(|| unsafe { ImageFrameHandle::retain(frame) });

    let mut natural_size = (natural_width, natural_height);
    let mut can_decode_at_reduced_sizes = can_decode_at_reduced_sizes;
    let mut reduction_denominator = first_reduction_denominator;
    // NB: The decoder parses untrusted data, so its word that the frame is a reduction of a larger image is only taken
    //     for a size the frame could have been reduced to.
    if let Some(frame) = &frame {
        let frame_size = (frame.width(), frame.height());
        let denominator_giving_frame = (frame_count == 1 && can_decode_at_reduced_sizes)
            .then(|| reduction_denominator_giving(frame_size, natural_size))
            .flatten();
        reduction_denominator = denominator_giving_frame.unwrap_or(1);
        if denominator_giving_frame.is_none() {
            natural_size = frame_size;
        }
        can_decode_at_reduced_sizes = denominator_giving_frame.is_some();
    }

    // NB: Only the first frame is kept, so only an image that has just the one can be decoded again. A reduced frame
    //     keeps the encoded data however small the image is, as only that data has the image's pixels at full size,
    //     e.g. for a small image decoded for a smaller viewport.
    let natural_size_in_bytes = usize::try_from(natural_size.0).unwrap_or(0)
        * usize::try_from(natural_size.1).unwrap_or(0)
        * core::mem::size_of::<u32>();
    let frame_is_reduced = reduction_denominator != 1;
    let keeps_encoded_data = frame_count == 1
        && encoded_data_size != 0
        && (frame.is_none() || frame_is_reduced || natural_size_in_bytes >= MINIMUM_DISCARDABLE_FRAME_SIZE);
    let encoded_data = keeps_encoded_data.then(|| {
        let mut capacity = 0;
        // SAFETY: Guaranteed by the caller.
        let buffer = unsafe { web_html_bitmap_image_take_encoded_data(encoded_data, &mut capacity) };
        EncodedData {
            buffer: NonNull::new(buffer).expect("the encoded data was taken"),
            capacity,
        }
    });

    let image_id = if draws_are_reported && encoded_data.is_some() {
        with_images(|images| {
            let id = images.next_image_id;
            images.next_image_id += 1;
            id
        })
    } else {
        0
    };

    let image = Rc::new_cyclic(|this| BitmapImage {
        clients,
        this: this.clone(),
        frame_id: Cell::new(frame.as_ref().map_or(0, ImageFrameHandle::id)),
        frame: RefCell::new(frame),
        natural_size,
        reduction_denominator: Cell::new(reduction_denominator),
        wanted_reduction_denominator: Cell::new(reduction_denominator),
        can_decode_at_reduced_sizes,
        is_decoding: Cell::new(false),
        encoded_data: RefCell::new(encoded_data),
        image_id,
        last_used: Cell::new(Instant::now()),
        failed_attempts_to_decode_again: Cell::new(0),
        decode_again_hold: Cell::new(None),
        discardable_frame_serial: Cell::new(None),
        is_finalized: Cell::new(false),
    });
    if image_id != 0 {
        with_images(|images| images.images_decoded_for_draws.insert(image_id, Rc::downgrade(&image)));
    }
    if image.has_encoded_data() && image.has_frame() {
        image.did_decode_frame();
    }
    (image, natural_size)
}

/// The Gfx::DecodedImageFrame the image has, which may be smaller than the image, or null while it has none. The image
/// keeps it alive until it is next asked for a frame.
///
/// # Safety
///
/// The image must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_bitmap_image_current_frame(image: &BitmapImage) -> *const c_void {
    image.frame_if_any()
}

/// The Gfx::DecodedImageFrame at the image's full size, or null if the image cannot be had at that size. The image keeps
/// it alive until it is next asked for a frame.
///
/// # Safety
///
/// The image must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_bitmap_image_default_frame(image: &BitmapImage) -> *const c_void {
    image.default_frame()
}

/// Ends a decode that web_html_bitmap_image_decode() started at 1/`reduction_denominator` of the natural
/// size, for the image if it is still alive, with the frame it gave, allocated with new for the image to take over, or
/// null if it gave none at that size.
///
/// # Safety
///
/// `image` must be the weak reference that web_html_bitmap_image_decode() was given, which this takes back, the frame must be one that C++ hands over or null, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_bitmap_image_did_decode(
    image: *const BitmapImage,
    reduction_denominator: u8,
    frame: *mut c_void,
) {
    with_images(|images| images.decodes_in_flight -= 1);
    // SAFETY: Guaranteed by the caller.
    let image = unsafe { Weak::from_raw(image) }.upgrade();
    // SAFETY: Guaranteed by the caller.
    let frame = (!frame.is_null()).then(|| unsafe { ImageFrameHandle::adopt(frame) });
    // NB: The image data that owns the image may be finalized but not swept yet. A frame that it took then would have
    //     the image join the discardable frames again, which nothing would leave anymore.
    if let Some(image) = image.filter(|image| !image.is_finalized.get()) {
        image.did_decode(reduction_denominator, frame);
    }
}

/// Runs what is due of the discards of idle frames and of the decodes that were held off, as the timer of the images
/// fires.
///
/// # Safety
///
/// The call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_bitmap_images_timer_fired() {
    let now = Instant::now();
    with_images(|images| images.timer_deadline = None);

    let discard_is_due = with_images(|images| {
        let due = images
            .next_discard_of_idle_frames
            .is_some_and(|deadline| deadline <= now);
        if due {
            images.next_discard_of_idle_frames = None;
        }
        due
    });
    if discard_is_due {
        discard_idle_frames(DISCARDABLE_FRAME_BUDGET, FRAME_IDLE_TIME_BEFORE_DISCARD);
    }

    loop {
        let due = with_images(|images| {
            let (&key, _) = images.decode_again_deadlines.first_key_value()?;
            if key.0 > now {
                return None;
            }
            images.decode_again_deadlines.remove(&key)
        });
        let Some(image) = due else {
            break;
        };
        if let Some(image) = image.upgrade() {
            image.decode_again_hold_ended();
        }
    }

    let next_deadline = with_images(|images| {
        let next_decode_again = images.decode_again_deadlines.first_key_value().map(|(key, _)| key.0);
        match (images.next_discard_of_idle_frames, next_decode_again) {
            (Some(discard), Some(decode_again)) => Some(discard.min(decode_again)),
            (discard, decode_again) => discard.or(decode_again),
        }
    });
    if let Some(deadline) = next_deadline {
        schedule_timer_for(deadline);
    }
}

/// For tests: discards the frame of every image that can be decoded again, in use or not, and answers how many it
/// discarded.
pub fn discard_all_discardable_frames(_: impl crate::stage::OnMainThread) -> usize {
    let images: Vec<_> = with_images(|images| images.discardable_frames.values().filter_map(Weak::upgrade).collect());
    for image in &images {
        image.discard_frame();
    }
    images.len()
}

/// For tests: discards the frame of every image that can be decoded again and that nothing needs, however little there is
/// to discard and however recently it was used, and answers how many it discarded.
pub fn discard_unneeded_frames(_: impl crate::stage::OnMainThread) -> usize {
    discard_idle_frames(0, Duration::ZERO)
}

pub fn set_delay_before_decoding_smaller(_: impl crate::stage::OnMainThread, delay: Duration) {
    with_images(|images| images.delay_before_decoding_smaller = delay);
}

/// Whether an image is being decoded beside the event loop.
///
/// # Safety
///
/// The call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_bitmap_images_have_decodes_in_flight() -> bool {
    with_images(|images| images.decodes_in_flight > 0)
}

/// For tests: how long an image is drawn smaller than its frame before it is decoded smaller, where zero decodes it
/// smaller right away, or the default where `has_delay` is not set.
///
/// # Safety
///
/// The call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_bitmap_images_set_delay_before_decoding_smaller_for_testing(
    has_delay: bool,
    delay_in_milliseconds: u64,
) {
    let delay = if has_delay {
        Duration::from_millis(delay_in_milliseconds)
    } else {
        DEFAULT_DELAY_BEFORE_DECODING_SMALLER
    };
    with_images(|images| images.delay_before_decoding_smaller = delay);
}

/// Takes note of the images that the recording `document` took in last draws, or that the document is gone.
fn set_images_drawn_by_document(document: DocumentId, scales: Option<&Arc<[ImageDrawScale]>>) {
    let drawn_before = with_images(|images| match scales {
        Some(scales) => images.drawn_by_documents.insert(document, Arc::clone(scales)),
        None => images.drawn_by_documents.remove(&document),
    });
    let Some(drawn_before) = drawn_before.filter(|before| scales.is_none_or(|scales| !Arc::ptr_eq(before, scales)))
    else {
        return;
    };
    for image in drawn_before.iter().filter_map(|scale| image_with_id(scale.image_id)) {
        if !image.is_drawn() {
            image.is_no_longer_drawn();
        }
    }
}

/// Lets go of what a document that is destroyed draws.
pub(crate) fn document_was_destroyed(document: DocumentId) {
    set_images_drawn_by_document(document, None);
}

/// The image with the id by which a recording reports how large it draws it.
fn image_with_id(id: NonZeroU64) -> Option<Rc<BitmapImage>> {
    // NB: A recording may still draw an image that has been collected since.
    with_images(|images| images.images_decoded_for_draws.get(&id.get()).and_then(Weak::upgrade))
}

/// Decodes the images that the draws report as drawn without a frame, or at another size than their frames hold pixels
/// for, at the size their draws need, where the device pixels the draws are in are shown at `device_pixel_scale` times their size.
pub(crate) fn decode_images_at_sizes_drawn(
    document: DocumentId,
    scales: &Arc<[ImageDrawScale]>,
    device_pixel_scale: f64,
) {
    set_images_drawn_by_document(document, Some(scales));
    for scale in scales.iter() {
        if let Some(image) = image_with_id(scale.image_id) {
            image.was_drawn_at(scale.device_pixels_per_image_pixel * device_pixel_scale as f32);
        }
    }
}

/// Decodes the images that the draws report and that have no frame while the caller waits, and answers whether there
/// were any, whose clients then paint them. Counts one that was decoded since the draws, too.
pub(crate) fn decode_drawn_images_without_frames(scales: &[ImageDrawScale]) -> bool {
    scales
        .iter()
        .filter_map(|scale| image_with_id(scale.image_id))
        .filter(|image| image.decode_for_painting_that_cannot_wait())
        .count()
        > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reductions_for_draws() {
        assert_eq!(reduction_denominator_for_draws_at(1.0), 1);
        assert_eq!(reduction_denominator_for_draws_at(0.5), 2);
        assert_eq!(reduction_denominator_for_draws_at(0.52), 2);
        assert_eq!(reduction_denominator_for_draws_at(0.25), 4);
        assert_eq!(reduction_denominator_for_draws_at(0.1), 8);
    }

    #[test]
    fn reductions_giving_a_frame() {
        assert_eq!(reduction_denominator_giving((100, 50), (100, 50)), Some(1));
        assert_eq!(reduction_denominator_giving((50, 25), (100, 50)), Some(2));
        assert_eq!(reduction_denominator_giving((13, 7), (100, 50)), Some(8));
        assert_eq!(reduction_denominator_giving((12, 7), (100, 50)), None);
    }
}
