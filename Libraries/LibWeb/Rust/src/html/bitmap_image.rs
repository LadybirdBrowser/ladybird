/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The decoded image data of a raster image whose frame the main thread keeps, for script that reads its pixels and for
//! the documents of SVG images: when its frame is discarded while it is not in use, and decoded again from the encoded
//! data. The display lists of any other document draw a still image, which the compositor has decoded itself.
//! https://html.spec.whatwg.org/multipage/images.html#img-req-data
//!
//! The cell of decoded image data that the image's clients and requests hold, see html::decoded_image, owns a
//! BitmapImage here.

use core::cell::{Cell, OnceCell, RefCell};
use core::ffi::c_void;
use core::ops::Bound;
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libgfx_rust::image_frame::ImageFrameHandle;
use libimagedecoderclient_rust::client::DecodeFailure;

use super::decoded_image::{DecodedImageDataRef, DecodedImageKind, ImageClients};
use crate::dom::bindings::OnMainThread;
use crate::html::animated_image::AnimatedImage;
use crate::image_decoder;
use crate::painting::drawn_image::EncodedImageHandle;
use crate::stage::MayRunScript;
use crate::stage::script_calls;

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    /// Whether something other than the frame holds the pixels of the Gfx::DecodedImageFrame.
    fn web_html_bitmap_image_frame_pixels_are_held_elsewhere(frame: *const c_void) -> bool;
    /// (Re)starts the one timer of the images, which calls rust_bitmap_images_timer_fired() after the delay.
    fn web_html_bitmap_images_start_timer(delay_in_milliseconds: i64);
}

script_calls! {
    /// Has the compositor of the element's page decode the encoded image, at 1/`reduction_denominator` of its natural
    /// size unless a display list draws it, and then runs `steps` with `decoded` or, if the image cannot be decoded,
    /// with `failed`, cells that it keeps alive until then.
    fn web_html_still_image_decode(
        element: *mut c_void,
        image: *const c_void,
        reduction_denominator: u8,
        decoded: *mut c_void,
        failed: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );
}

// NB: A page can hold on to many more images than it shows, e.g. a map that keeps the image of every tile it has
//     uploaded to a WebGL texture. Once the frames of images that can be decoded again add up to more than this, the
//     ones that have not been used for a while are discarded, least recently used first.
const DISCARDABLE_FRAME_BUDGET: usize = 16 * 1024 * 1024;
const FRAME_IDLE_TIME_BEFORE_DISCARD: Duration = Duration::from_secs(5);
// NB: Frames that something else holds may be let go of at any time, which nothing tells us about, so they are looked
//     at again after this long.
const HELD_FRAME_RECHECK_DELAY: Duration = Duration::from_secs(30);
// Small images keep their frame and are decoded before they count as loaded.
pub const MINIMUM_DISCARDABLE_FRAME_SIZE: usize = 32 * 1024;
// NB: Decoding again can fail for a while, e.g. while the image decoder is restarted, so it is tried again after this,
//     with the delay doubling after each failure, until it has failed this many times.
const DELAY_BEFORE_DECODING_AGAIN_AFTER_FAILURE: Duration = Duration::from_secs(1);
const MAX_FAILED_ATTEMPTS_TO_DECODE_AGAIN: u8 = 5;
/// The images of the main thread, which their timer and their discards reach.
struct Images {
    /// The images whose frames can be discarded and decoded again, by the serial of their last use, least recently
    /// used first.
    discardable_frames: BTreeMap<u64, Weak<dyn Discardable>>,
    discardable_frame_bytes: usize,
    next_use_serial: u64,
    /// When the idle frames are next discarded, if they are to be.
    next_discard_of_idle_frames: Option<Instant>,
    /// The images whose decodes are held off, by when the hold ends and the serial of the hold.
    decode_again_deadlines: BTreeMap<(Instant, u64), Weak<BitmapImage>>,
    next_decode_again_serial: u64,
    /// When the timer fires next, if it runs.
    timer_deadline: Option<Instant>,
}

thread_local! {
    static IMAGES: RefCell<Images> = const { RefCell::new(Images {
        discardable_frames: BTreeMap::new(),
        discardable_frame_bytes: 0,
        next_use_serial: 1,
        next_discard_of_idle_frames: None,
        decode_again_deadlines: BTreeMap::new(),
        next_decode_again_serial: 1,
        timer_deadline: None,
    }) };
}

fn with_images<R>(f: impl FnOnce(&mut Images) -> R) -> R {
    IMAGES.with(|images| f(&mut images.borrow_mut()))
}

trait Discardable {
    fn last_used(&self) -> Instant;
    fn frame_is_held(&self) -> bool;
    fn discard_frame(&self);
}

fn register_frame(owner: Weak<dyn Discardable>, size: usize) -> u64 {
    let (serial, over_budget) = with_images(|images| {
        let serial = images.next_use_serial;
        images.next_use_serial += 1;
        images.discardable_frames.insert(serial, owner);
        images.discardable_frame_bytes += size;
        (serial, images.discardable_frame_bytes > DISCARDABLE_FRAME_BUDGET)
    });
    if over_budget {
        schedule_discard_of_idle_frames(FRAME_IDLE_TIME_BEFORE_DISCARD);
    }
    serial
}

fn unregister_frame(serial: u64, size: usize) {
    with_images(|images| {
        images.discardable_frames.remove(&serial);
        images.discardable_frame_bytes -= size;
    });
}

#[derive(Default)]
pub(crate) struct UnpremultipliedFrame {
    cache: OnceCell<Rc<UploadFrame>>,
    cannot_be_decoded: Cell<bool>,
}

struct UploadFrame {
    frame: RefCell<Option<ImageFrameHandle>>,
    serial: Cell<u64>,
    last_used: Cell<Instant>,
}

impl Discardable for UploadFrame {
    fn last_used(&self) -> Instant {
        self.last_used.get()
    }

    fn frame_is_held(&self) -> bool {
        false
    }

    fn discard_frame(&self) {
        if let Some(frame) = self.frame.take() {
            unregister_frame(self.serial.get(), frame.size_in_bytes());
        }
    }
}

impl Drop for UploadFrame {
    fn drop(&mut self) {
        self.discard_frame();
    }
}

impl UnpremultipliedFrame {
    pub(crate) fn decode(
        &self,
        decode: impl FnOnce() -> Result<ImageFrameHandle, DecodeFailure>,
    ) -> Option<ImageFrameHandle> {
        if self.cannot_be_decoded.get() {
            return None;
        }
        // NB: A decoder that is gone says nothing about the image, so the next request asks a new one.
        decode()
            .inspect_err(|error| self.cannot_be_decoded.set(*error != DecodeFailure::Disconnected))
            .ok()
    }

    pub(crate) fn store(&self, frame: ImageFrameHandle) -> *const c_void {
        let cache = self.cache.get_or_init(|| {
            Rc::new(UploadFrame {
                frame: RefCell::default(),
                serial: Cell::new(0),
                last_used: Cell::new(Instant::now()),
            })
        });
        cache.discard_frame();
        let raw = frame.as_raw();
        cache.last_used.set(Instant::now());
        cache.serial.set(register_frame(
            Rc::downgrade(cache) as Weak<dyn Discardable>,
            frame.size_in_bytes(),
        ));
        cache.frame.replace(Some(frame));
        raw
    }

    pub(crate) fn get(&self) -> Option<*const c_void> {
        let cache = self.cache.get()?;
        let frame = cache.frame.borrow();
        let frame = frame.as_ref()?;
        cache.last_used.set(Instant::now());
        cache.serial.set(mark_used(cache.serial.get()));
        Some(frame.as_raw())
    }

    fn discard(&self) {
        if let Some(cache) = self.cache.get() {
            cache.discard_frame();
        }
    }

    pub(crate) fn size_in_bytes(&self) -> usize {
        self.cache.get().map_or(0, |cache| {
            cache.frame.borrow().as_ref().map_or(0, ImageFrameHandle::size_in_bytes)
        })
    }
}

fn mark_used(serial: u64) -> u64 {
    with_images(|images| {
        let frame = images.discardable_frames.remove(&serial).unwrap();
        let serial = images.next_use_serial;
        images.next_use_serial += 1;
        images.discardable_frames.insert(serial, frame);
        serial
    })
}

pub(crate) fn decode_frame(
    data: AnonymousBuffer,
    size: (i32, i32),
    premultiply_alpha: bool,
    id: u64,
) -> Result<ImageFrameHandle, DecodeFailure> {
    let frame = image_decoder::decode_first_frame_synchronously(data, premultiply_alpha)
        .inspect_err(|error| ak::dbgln!("Could not decode an image again: {error}"))?;
    // NB: The decoder parses untrusted data, so a frame of another size than the image's is not trusted.
    ImageFrameHandle::receive_with_id(frame, id)
        .filter(|frame| (frame.width(), frame.height()) == size)
        .ok_or(DecodeFailure::Failed("The frame isn't usable".into()))
}

pub(crate) fn is_opaque(frame: &ImageFrameHandle) -> bool {
    use libimagedecoderclient_rust::image::BitmapFormat;
    let format = frame.bitmap_format_value();
    if format == BitmapFormat::BGRx8888 as i32 || format == BitmapFormat::RGBx8888 as i32 {
        return true;
    }
    // SAFETY: The handle keeps the pixels mapped and immutable.
    let bytes = unsafe { ak::slice_from_raw_parts(frame.pixels().as_ptr(), frame.size_in_bytes()) };
    bytes.chunks_exact(frame.pitch()).all(|row| {
        row[..frame.minimum_pitch()]
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[3] == 255)
    })
}

pub struct BitmapImage {
    unpremultiplied: UnpremultipliedFrame,
    small_image_bytes: Option<Box<[u8]>>,
    opaque: Cell<Option<bool>>,
    /// The clients of the image data that owns this.
    clients: Rc<ImageClients>,
    this: Weak<BitmapImage>,
    frame: RefCell<Option<ImageFrameHandle>>,
    natural_size: (i32, i32),
    /// The frame is, or is to be, the image decoded at 1/reduction_denominator of its natural size.
    reduction_denominator: Cell<u8>,
    /// The image with its encoded data, from which the decoded frame may be decoded again. It is discarded while it is not
    /// in use.
    still_image: Option<EncodedImageHandle>,
    /// Whether display lists draw the still image. Otherwise, the clients draw the frame.
    is_drawn_as_still_image: bool,
    /// The id of the last frame the image had, or 0 before it had any.
    frame_id: Cell<u64>,
    last_used: Cell<Instant>,
    failed_attempts_to_decode_again: Cell<u8>,
    /// Holds a decode off after one failed. The key of the image in the decode again deadlines.
    decode_again_hold: Cell<Option<(Instant, u64)>>,
    /// The key of the image in the discardable frames, while it is there.
    discardable_frame_serial: Cell<Option<u64>>,
}

impl BitmapImage {
    /// The image to decode the frame from again, unless that has failed for good.
    fn still_image_to_decode(&self) -> Option<&EncodedImageHandle> {
        self.still_image
            .as_ref()
            .filter(|_| self.failed_attempts_to_decode_again.get() < MAX_FAILED_ATTEMPTS_TO_DECODE_AGAIN)
    }

    fn frame_size_in_bytes(&self) -> usize {
        self.frame.borrow().as_ref().map_or(0, ImageFrameHandle::size_in_bytes)
    }

    fn leave_discardable_frames(&self) {
        let Some(serial) = self.discardable_frame_serial.take() else {
            return;
        };
        unregister_frame(serial, self.frame_size_in_bytes());
    }

    fn mark_frame_used(&self) {
        self.last_used.set(Instant::now());
        if let Some(serial) = self.discardable_frame_serial.get() {
            self.discardable_frame_serial.set(Some(mark_used(serial)));
        }
    }

    fn did_decode_frame(&self) {
        debug_assert!(self.frame.borrow().is_some());
        debug_assert!(self.discardable_frame_serial.get().is_none());
        self.discardable_frame_serial
            .set(Some(register_frame(self.this.clone(), self.frame_size_in_bytes())));
    }
}

impl Discardable for BitmapImage {
    fn last_used(&self) -> Instant {
        self.last_used.get()
    }

    /// Whether discarding the frame would save nothing, as something needs it or holds its pixels.
    fn frame_is_held(&self) -> bool {
        if self.is_drawn_as_still_image {
            return false;
        }
        let may_render = self.clients.have_clients_that_may_render();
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
        self.set_frame(None);
        self.unpremultiplied.discard();
    }
}

impl BitmapImage {
    fn set_frame(&self, frame: Option<ImageFrameHandle>) {
        if let Some(still_image) = &self.still_image {
            still_image.set_pixels(frame.as_ref());
        }
        self.frame.replace(frame);
    }

    /// The frame the image has, or null.
    fn frame_if_any(&self) -> *const c_void {
        self.frame
            .borrow()
            .as_ref()
            .map_or(core::ptr::null(), ImageFrameHandle::as_raw)
    }

    /// The frame of the image, which is decoded while the caller waits if the image has none.
    pub(crate) fn ensure_frame(&self) -> *const c_void {
        let Some(still_image) = self.still_image_to_decode() else {
            return self.frame_if_any();
        };

        self.mark_frame_used();
        if let Some(frame) = self.frame.borrow().as_ref().map(ImageFrameHandle::as_raw) {
            return frame;
        }

        // NB: A decode that failed is not tried again until the hold ends, so that a frame that cannot be had for a
        //     while does not cost a synchronous decode request on each use.
        if self.decode_again_hold.get().is_some() {
            return core::ptr::null();
        }

        // NB: The pixels are those of the discarded frame, if there was one, so the frame keeps its id, by which caches may
        //     still hold it.
        let Ok(frame) = decode_frame(still_image.encoded_data(), self.natural_size, true, self.frame_id.get()) else {
            self.did_fail_to_decode_again();
            return core::ptr::null();
        };
        self.keep_frame(frame)
    }

    fn keep_frame(&self, frame: ImageFrameHandle) -> *const c_void {
        self.frame_id.set(frame.id());
        self.failed_attempts_to_decode_again.set(0);
        self.set_frame(Some(frame));
        self.did_decode_frame();
        // NB: The frame may be decoded while it is being painted or read from script, which is no time for the clients to
        //     start over, so they are told once that is done.
        if !self.is_drawn_as_still_image {
            self.clients.notify_later();
        }
        self.frame_if_any()
    }

    /// Whether the image has a frame, or can have it decoded again.
    pub fn is_available(&self) -> bool {
        self.frame.borrow().is_some() || self.still_image_to_decode().is_some()
    }

    fn did_fail_to_decode_again(&self) {
        let failed_attempts = self.failed_attempts_to_decode_again.get() + 1;
        self.failed_attempts_to_decode_again.set(failed_attempts);
        if failed_attempts >= MAX_FAILED_ATTEMPTS_TO_DECODE_AGAIN {
            self.leave_discardable_frames();
            return;
        }
        let delay = DELAY_BEFORE_DECODING_AGAIN_AFTER_FAILURE * (1 << (failed_attempts - 1));
        let deadline = Instant::now() + delay;
        let key = with_images(|images| {
            let key = (deadline, images.next_decode_again_serial);
            images.next_decode_again_serial += 1;
            images.decode_again_deadlines.insert(key, self.this.clone());
            key
        });
        self.decode_again_hold.set(Some(key));
        schedule_timer_for(deadline);
    }

    /// What display lists draw the image as, or none for one whose clients draw its frame.
    pub(crate) fn still_image(&self) -> Option<&EncodedImageHandle> {
        self.still_image.as_ref().filter(|_| self.is_drawn_as_still_image)
    }

    /// Has the image decoded for the element that shows it, so that it is drawn at once if it is drawn soon, and then runs
    /// `steps` with `decoded` or, if the image cannot be decoded, with `failed`. Answers whether it does, which it does not for
    /// an image whose frame display lists draw.
    ///
    /// # Safety
    ///
    /// The pointers must be to a live element and live cells, which `steps` must take, and the call must be made on the main
    /// thread.
    pub unsafe fn decode_for_element(
        &self,
        cx: impl OnMainThread,
        element: *mut c_void,
        decoded: *mut c_void,
        failed: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    ) -> bool {
        let main_thread = &mut MayRunScript::of(cx);
        let Some(still_image) = self.still_image() else {
            return false;
        };
        // SAFETY: Guaranteed by the caller, and the image is live for the call.
        unsafe {
            web_html_still_image_decode(
                main_thread,
                element,
                still_image.as_raw(),
                self.reduction_denominator.get(),
                decoded,
                failed,
                steps,
            );
        }
        true
    }

    /// The frame at the image's full size, for whatever reads the image's own pixels, e.g. a canvas it is drawn into, or
    /// none if the image cannot be had at that size.
    fn default_frame(&self) -> *const c_void {
        if self.reduction_denominator.get() != 1 {
            if self.still_image_to_decode().is_none() {
                return core::ptr::null();
            }
            // NB: The reduced frame has too few pixels for whatever reads the image's own. What was made from it names it by
            //     its id, so the frame at full size gets an id of its own.
            self.leave_discardable_frames();
            self.set_frame(None);
            self.frame_id.set(0);
            self.reduction_denominator.set(1);
        }
        self.ensure_frame()
    }

    fn unpremultiplied_frame(&self) -> Option<*const c_void> {
        self.mark_frame_used();
        if let Some(frame) = self.unpremultiplied.get() {
            return Some(frame);
        }
        if self.reduction_denominator.get() == 1
            && let Some(frame) = self.frame.borrow().as_ref()
        {
            let opaque = self.opaque.get().unwrap_or_else(|| {
                let opaque = is_opaque(frame);
                self.opaque.set(Some(opaque));
                opaque
            });
            if opaque {
                return Some(frame.as_raw());
            }
        }

        if self.decode_again_hold.get().is_some() {
            return None;
        }
        let data = if let Some(bytes) = &self.small_image_bytes {
            AnonymousBuffer::create_with_bytes(bytes).ok()?
        } else {
            self.still_image_to_decode()?.encoded_data()
        };
        let frame = self
            .unpremultiplied
            .decode(|| decode_frame(data, self.natural_size, false, 0))?;
        // The decoder marks opaque frames premultiplied, so one decode serves both uploads and painting.
        if frame.alpha_type_value() == libimagedecoderclient_rust::image::AlphaType::Premultiplied as i32 {
            self.opaque.set(Some(true));
            self.leave_discardable_frames();
            self.reduction_denominator.set(1);
            self.last_used.set(Instant::now());
            return Some(self.keep_frame(frame));
        }
        self.opaque.set(Some(false));
        Some(self.unpremultiplied.store(frame))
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
        let encoded = self
            .still_image
            .as_ref()
            .map_or(0, EncodedImageHandle::encoded_data_size);
        encoded
            .saturating_add(self.frame_size_in_bytes())
            .saturating_add(self.small_image_bytes.as_ref().map_or(0, |bytes| bytes.len()))
            .saturating_add(self.unpremultiplied.size_in_bytes())
    }

    pub fn finalize(&self) {
        // NB: Clients that die along with the image data cannot unregister from it, since their weak pointers to it are
        //     cleared first. So the image data leaves the list now, before a discard can look at those clients, instead
        //     of when it is swept.
        self.leave_discardable_frames();
        if let Some(key) = self.decode_again_hold.take() {
            with_images(|images| images.decode_again_deadlines.remove(&key));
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
        let time_since_last_use = now.saturating_duration_since(image.last_used());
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

impl DecodedImageDataRef {
    /// The image that the image data holds, if it is a raster image whose frame the main thread keeps.
    pub fn bitmap_image(&self) -> Option<&BitmapImage> {
        let facts = self.facts();
        // SAFETY: The content of a raster image is its BitmapImage, which the image data keeps alive.
        (facts.kind == DecodedImageKind::Bitmap).then(|| unsafe { &*facts.content.cast::<BitmapImage>() })
    }

    /// The frame of a raster image at its full size, the first one of an animated image, or none if the image cannot be
    /// had at that size.
    pub(crate) fn full_size_frame(&self) -> Option<ImageFrameHandle> {
        if let Some(image) = self.bitmap_image() {
            let frame = image.default_frame();
            // SAFETY: The image keeps the frame alive until it is next asked for one.
            return (!frame.is_null()).then(|| unsafe { ImageFrameHandle::retain(frame) });
        }
        let facts = self.facts();
        // SAFETY: The content of an animated image is its AnimatedImage, which the image data keeps alive.
        (facts.kind == DecodedImageKind::AnimatedBitmap)
            .then(|| unsafe { &*facts.content.cast::<AnimatedImage>() }.first_frame().clone())
    }
}

/// Makes the image of decoded image data with the clients, which shows `frame`, of an image of the natural size. There is none
/// for a still image that is yet to be decoded. It is, or is to be unless something tells how large the image is drawn, the
/// image at 1/`reduction_denominator` of its size.
///
/// The image keeps the encoded data where it can discard its frame and decode it again, which it does at its full size.
/// `is_drawn_as_still_image` tells whether the display lists that draw such an image name it as a still image, which the
/// compositor has decoded itself, rather than its frame.
pub fn create(
    clients: Rc<ImageClients>,
    frame: Option<ImageFrameHandle>,
    natural_size: (i32, i32),
    can_decode_at_reduced_sizes: bool,
    reduction_denominator: u8,
    is_drawn_as_still_image: bool,
    encoded_data: AnonymousBuffer,
) -> Rc<BitmapImage> {
    // NB: A reduced frame keeps the encoded data however small the image is, as only that data has the image's pixels at full
    //     size, e.g. for a small image decoded for a smaller viewport.
    let natural_size_in_bytes = usize::try_from(natural_size.0).unwrap_or(0)
        * usize::try_from(natural_size.1).unwrap_or(0)
        * core::mem::size_of::<u32>();
    let frame_is_reduced = reduction_denominator != 1;
    let keeps_encoded_data =
        frame.is_none() || frame_is_reduced || natural_size_in_bytes >= MINIMUM_DISCARDABLE_FRAME_SIZE;
    let opaque = frame.as_ref().filter(|_| !keeps_encoded_data).map(is_opaque);
    let small_image_bytes = if opaque == Some(false) {
        encoded_data
            .map_read_only()
            .ok()
            .and_then(|mapping| mapping.try_to_vec().ok())
            .map(Vec::into_boxed_slice)
    } else {
        None
    };
    let still_image =
        keeps_encoded_data.then(|| EncodedImageHandle::new(natural_size, can_decode_at_reduced_sizes, encoded_data));

    let image = Rc::new_cyclic(|this| BitmapImage {
        clients,
        small_image_bytes,
        opaque: Cell::new(opaque),
        unpremultiplied: UnpremultipliedFrame::default(),
        this: this.clone(),
        frame_id: Cell::new(frame.as_ref().map_or(0, ImageFrameHandle::id)),
        frame: RefCell::new(frame),
        natural_size,
        reduction_denominator: Cell::new(reduction_denominator),
        is_drawn_as_still_image: is_drawn_as_still_image && still_image.is_some(),
        still_image,
        last_used: Cell::new(Instant::now()),
        failed_attempts_to_decode_again: Cell::new(0),
        decode_again_hold: Cell::new(None),
        discardable_frame_serial: Cell::new(None),
    });
    if let Some(still_image) = &image.still_image
        && let Some(frame) = &*image.frame.borrow()
    {
        still_image.set_pixels(Some(frame));
        image.did_decode_frame();
    }
    image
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
pub unsafe extern "C" fn rust_bitmap_image_default_frame(
    image: &BitmapImage,
    premultiply_alpha: bool,
) -> *const c_void {
    if !premultiply_alpha && let Some(frame) = image.unpremultiplied_frame() {
        return frame;
    }
    image.default_frame()
}

/// The id by which display lists name the image as a still image, or 0 for one whose frame they draw.
///
/// # Safety
///
/// The image must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_bitmap_image_still_image_id(image: &BitmapImage) -> u64 {
    image.still_image().map_or(0, EncodedImageHandle::id)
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
            image.decode_again_hold.set(None);
            // NB: The image is decoded as it is painted, so its clients are told that it may be, which makes one that paints
            //     it paint again.
            if !image.is_drawn_as_still_image && image.frame.borrow().is_none() {
                image.clients.notify();
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[unsafe(no_mangle)]
    extern "C" fn web_html_bitmap_images_start_timer(_: i64) {}

    #[unsafe(no_mangle)]
    extern "C" fn web_html_bitmap_image_frame_pixels_are_held_elsewhere(_: *const c_void) -> bool {
        false
    }

    #[unsafe(no_mangle)]
    extern "C" fn web_html_decoded_image_data_have_clients_that_may_render(
        _: *const Cell<*mut c_void>,
        _: usize,
    ) -> bool {
        false
    }

    #[unsafe(no_mangle)]
    extern "C" fn web_html_decoded_image_data_have_clients_that_paint(_: *const Cell<*mut c_void>, _: usize) -> bool {
        false
    }

    #[test]
    fn discarding_a_frame_also_discards_its_unpremultiplied_pixels() {
        // SAFETY: The test stub uses the pointer value as the frame id without dereferencing it.
        let frame = |id| unsafe { ImageFrameHandle::retain(core::ptr::without_provenance(id)) };
        let image = create(
            Rc::default(),
            Some(frame(1)),
            (200, 200),
            false,
            1,
            true,
            AnonymousBuffer::create_with_bytes(&[0]).unwrap(),
        );
        image.unpremultiplied.store(frame(2));
        assert_ne!(image.frame_if_any(), image.unpremultiplied.get().unwrap());
        with_images(|images| assert_eq!(images.discardable_frames.len(), 2));
        image.discard_frame();
        assert!(image.frame_if_any().is_null());
        assert!(image.unpremultiplied.get().is_none());
        with_images(|images| {
            assert!(images.discardable_frames.is_empty());
            assert_eq!(images.discardable_frame_bytes, 0);
        });
    }

    #[test]
    fn unpremultiplied_pixels_are_decoded_again_only_if_the_decoder_was_gone() {
        let unpremultiplied = UnpremultipliedFrame::default();
        let decodes = Cell::new(0);
        let fail_with = |failure| {
            let frame = unpremultiplied.decode(|| {
                decodes.set(decodes.get() + 1);
                Err(failure)
            });
            assert!(frame.is_none());
            decodes.get()
        };
        assert_eq!(fail_with(DecodeFailure::Disconnected), 1);
        assert_eq!(fail_with(DecodeFailure::Failed("Bad data".into())), 2);
        assert_eq!(fail_with(DecodeFailure::Disconnected), 2);
    }
}
