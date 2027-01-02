/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The CSS image resources of a document: the shared resource request that the url() values of the document that name
//! the same image with the same request modifiers share, and the clients that show it.
//!
//! The document holds the cell of its resources. A resource keeps its request alive while it has clients, and for a
//! while after its last client left, so that a new client of the same image takes the request rather than fetch the
//! image anew.
//!
//! The clients of the resources are the entries of client sets: the images that one owner shows, as the images that the
//! style of a layout node asks for, which the owner registers with their resources together and drops together before
//! it dies. A resource tells each of its clients, through the handler of its set, once its image loads and whenever it
//! changes after that.
//!
//! While a resource has clients and its image has loaded, the resource is one client of the decoded image data of its
//! image. The image data names it in its client slots by the address of an ImageDataClient with the lowest bit set,
//! which HTML::DecodedImageData passes back to web_rust_css_image_resources_image_data_did_update().

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;
use smallvec::SmallVec;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ak::{SmallGeneration, SmallGenerationAdvance, SmallGenerationCounter};
use libfetch_rust::infrastructure::http::request::{Destination, Mode};
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, GcWeak, Trace, Visitor, Vm};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_core::DocumentCell;
use libweb_rust::domurl;
use libweb_rust::html::decoded_image::DecodedImageDataRef;
use libweb_rust::html::image_hooks::{ImageClient, ImageUpdate, StyleValueData};
use libweb_rust::image_resource_key::{ImageResourceKey, ImageResourceSource, ResolvedImage, image_resource_key};

use super::fetch::StyleResourceContext;
use crate::bindings::promise::{OnceSteps, WaitingSteps};
use crate::dom::document::{CppDocument, document_of};
use crate::fetch::infrastructure::http::requests::materialize;
use crate::html::decoded_image_data::{DecodedImageData, data_from_ref, register_client, unregister_client};
use crate::html::shared_resource_request::{
    PixelUse, RequestRef, SharedResourceRequest, add_callbacks, get_or_create_for_request, prune_image_caches,
};

/// How many resources without clients wait for a new client before the first of them go.
const UNUSED_RESOURCE_LIMIT: usize = 32;

/// The generation prevents stale callbacks from referring to a new resource in the same slot.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ResourceId {
    index: u32,
    generation: SmallGeneration,
}

/// What the decoded image data of a resource names the resource by, see the module documentation.
struct ImageDataClient {
    /// NB: The address of the resources, which hold the registration of the client and so outlive it.
    resources: NonNull<c_void>,
    id: ResourceId,
}

/// The registration of a resource with the decoded image data of its image, which ends as it is dropped.
struct ImageDataRegistration {
    client: Box<ImageDataClient>,
    /// NB: The request of the resource keeps the image data alive, but the two may be collected together with the
    ///     document, after which the registration has nothing to end.
    image_data: GcWeak<EmbedderCell<DecodedImageData>>,
}

impl ImageDataRegistration {
    fn tagged_client(&self) -> NonNull<c_void> {
        let address = core::ptr::from_ref::<ImageDataClient>(&self.client).cast::<u8>();
        // SAFETY: The client is at least 2-aligned, so the address with the lowest bit set is not null.
        unsafe { NonNull::new_unchecked(address.wrapping_add(1).cast_mut().cast()) }
    }
}

impl Drop for ImageDataRegistration {
    fn drop(&mut self) {
        if let Some(image_data) = self.image_data.get() {
            unregister_client(&image_data, self.tagged_client());
        }
    }
}

/// A client of a resource: the entry `entry` of the client set in the slot `set`.
#[derive(Clone, Copy)]
struct ClientRef {
    set: u32,
    entry: u32,
}

/// An image a client set shows.
struct ClientEntry {
    /// The resource of the image, if it has one, and what the entry is among its clients.
    registration: Option<(ResourceId, u32)>,
    /// Whether paint timing is told of the image once it is available, and whether it was.
    reports_to_paint_timing: bool,
    reported_to_paint_timing: bool,
}

/// The images that one owner shows, see the module documentation.
struct ClientSet {
    client: NonNull<dyn ImageClient>,
    entries: SmallVec<[ClientEntry; 1]>,
}

struct ClientSetSlot {
    /// Moves on as a set leaves the slot.
    generation: SmallGenerationCounter,
    set: Option<ClientSet>,
}

struct Resource {
    key: Rc<ImageResourceKey>,
    request: RequestRef,
    /// The clients registered with the resource, or none where one left.
    clients: Vec<Option<ClientRef>>,
    /// The indices of the clients that left.
    free_client_indices: Vec<u32>,
    client_count: u32,
    image_data_registration: Option<ImageDataRegistration>,
}

struct Slot {
    /// Moves on as a resource leaves the slot.
    generation: SmallGenerationCounter,
    resource: Option<Resource>,
}

// SAFETY: Visits the request of the resource in the slot, the only cell it keeps alive.
unsafe impl Trace for Slot {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        if let Some(resource) = &self.resource {
            resource.request.trace(visitor);
        }
    }
}

/// The CSS image resources of a document, which the document holds.
pub(crate) struct CssImageResources {
    document: CppDocument,
    slots: GcRefCell<Vec<Slot>>,
    free_slots: RefCell<Vec<u32>>,
    /// All live resources, including those waiting to be removed as unused.
    by_key: RefCell<HashMap<Rc<ImageResourceKey>, ResourceId>>,
    last_image: RefCell<Option<(ImageResourceSource, ResourceId)>>,
    /// The resources whose last client left since the rendering was last updated, see note_unused().
    unused: RefCell<Vec<ResourceId>>,
    client_sets: RefCell<Vec<ClientSetSlot>>,
    free_client_sets: RefCell<Vec<u32>>,
}

// SAFETY: Visits the document and the requests of the resources, every cell that the resources keep alive.
unsafe impl Trace for CssImageResources {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.document.trace(visitor);
        self.slots.trace(visitor);
    }
}

unsafe extern "C" fn finalize(cell: *mut c_void) {
    // SAFETY: LibGC passes a cell of the class that it found dead, while it is still intact.
    let resources = unsafe { &*cell.cast::<EmbedderCell<CssImageResources>>() };
    // NB: Finalizers run in no fixed order, so the registrations end here, rather than as the resources are dropped.
    // SAFETY: Nothing borrows the state of a dead cell.
    unsafe { resources.stop_notifying_clients() };
}

static CSS_IMAGE_RESOURCES_CLASS: EmbedderClass<CssImageResources> =
    EmbedderClass::new("CssImageResources").with_finalize(finalize);

impl EmbedderValue for CssImageResources {
    const CLASS: &'static EmbedderClass<Self> = &CSS_IMAGE_RESOURCES_CLASS;
}

type ResourcesRef = Gc<EmbedderCell<CssImageResources>>;

/// The resources of the document, unless it never showed a CSS image.
fn resources_of(document: &CppDocument) -> Option<ResourcesRef> {
    // SAFETY: The cell is of the class.
    unsafe { document.embedder_cell(DocumentCell::CssImageResources) }
}

/// The resources of the document, which are made the first time it shows a CSS image.
fn ensure_resources_of(vm: &Vm, document: &CppDocument) -> ResourcesRef {
    resources_of(document).unwrap_or_else(|| {
        let resources = CSS_IMAGE_RESOURCES_CLASS.allocate(vm, |_| CssImageResources {
            document: document.clone(),
            slots: GcRefCell::new(Vec::new()),
            free_slots: RefCell::new(Vec::new()),
            by_key: RefCell::new(HashMap::new()),
            last_image: RefCell::new(None),
            unused: RefCell::new(Vec::new()),
            client_sets: RefCell::new(Vec::new()),
            free_client_sets: RefCell::new(Vec::new()),
        });
        // SAFETY: The cell is of the class.
        unsafe { document.set_embedder_cell(DocumentCell::CssImageResources, resources) };
        resources
    })
}

/// What a resource tells its clients with once its image loads.
#[derive(Clone, Copy, Trace)]
struct LoadCaptures {
    resources: ResourcesRef,
    #[gc(untraced)]
    id: ResourceId,
}

impl CssImageResources {
    fn live_index(&self, id: ResourceId) -> Option<usize> {
        let slots = self.slots.borrow();
        let slot = slots.get(id.index as usize)?;
        (slot.generation.current() == id.generation && slot.resource.is_some()).then_some(id.index as usize)
    }

    fn find(&self, key: &ImageResourceKey) -> Option<ResourceId> {
        self.by_key.borrow().get(key).copied()
    }

    /// Discard stopped requests with no clients so the next client starts a fresh fetch.
    fn for_new_user(&self, vm: &Vm, id: ResourceId) -> Option<ResourceId> {
        let index = self.live_index(id)?;
        let is_stopped_without_clients = {
            let slots = self.slots.borrow();
            let resource = slots[index].resource.as_ref().expect("the slot is live");
            resource.client_count == 0 && resource.request.is_stopped()
        };
        if is_stopped_without_clients {
            self.remove(vm, id);
            return None;
        }
        Some(id)
    }

    fn add(&self, vm: &Vm, key: ImageResourceKey, request: RequestRef) -> ResourceId {
        let key = Rc::new(key);
        let mut slots = self.slots.borrow_mut(vm);
        let index = self.free_slots.borrow_mut().pop().unwrap_or_else(|| {
            slots.push(Slot {
                generation: SmallGenerationCounter::new(),
                resource: None,
            });
            u32::try_from(slots.len() - 1).expect("a document has fewer than 2^32 CSS image resources")
        });
        let slot = &mut slots[index as usize];
        let id = ResourceId {
            index,
            generation: slot.generation.current(),
        };
        let previous = self.by_key.borrow_mut().insert(key.clone(), id);
        debug_assert!(previous.is_none(), "the caller adds only a new resource");
        slot.resource = Some(Resource {
            key,
            request,
            clients: Vec::new(),
            free_client_indices: Vec::new(),
            client_count: 0,
            image_data_registration: None,
        });
        id
    }

    fn remove(&self, vm: &Vm, id: ResourceId) {
        if self
            .last_image
            .borrow()
            .as_ref()
            .is_some_and(|(_, cached)| *cached == id)
        {
            self.last_image.take();
        }
        let mut slots = self.slots.borrow_mut(vm);
        let index = id.index;
        let slot = &mut slots[index as usize];
        let resource = slot.resource.take().expect("the resource is live");
        let removed = self.by_key.borrow_mut().remove(&resource.key);
        debug_assert!(removed == Some(id));
        // NB: A slot whose generations start over is not used again, as a stale ID could name what it holds next.
        if slot.generation.advance() == SmallGenerationAdvance::New {
            self.free_slots.borrow_mut().push(index);
        }
    }

    /// Notes that the last client of the resource left.
    ///
    /// OPTIMIZATION: A resource whose last client leaves stays until the rendering is next updated, see
    ///               remove_unused(). Elements replaced by others that take the same image, as a subtree rebuilt from
    ///               markup is, let the new clients take the resource the old ones left rather than fetch the image
    ///               anew. The resource stops animating its image as its last client leaves, and the resources left
    ///               unused are bounded, so one left behind holds only memory, and not for long.
    fn note_unused(&self, vm: &Vm, id: ResourceId) {
        let length = {
            let mut unused = self.unused.borrow_mut();
            unused.push(id);
            unused.len()
        };
        if length > UNUSED_RESOURCE_LIMIT {
            self.remove_unused(vm);
        }
    }

    /// Removes the resources whose last client left and that took no new client since, and prunes the image resource
    /// caches of the document if any went.
    fn remove_unused(&self, vm: &Vm) {
        // NB: A resource can be noted more than once, and a resource noted can have taken a new client since.
        let unused = core::mem::take(&mut *self.unused.borrow_mut());
        let mut removed_any = false;
        for id in unused {
            let Some(index) = self.live_index(id) else {
                continue;
            };
            if self.slots.borrow()[index]
                .resource
                .as_ref()
                .expect("the slot is live")
                .client_count
                != 0
            {
                continue;
            }
            self.remove(vm, id);
            removed_any = true;
        }

        // NB: A request whose fetch completed while a removed resource still waited was kept from pruning by that
        //     resource, so prune once more now that it went.
        if removed_any {
            prune_image_caches(vm, &self.document);
        }
    }

    /// Drops every client set, and ends the registrations of the resources with their image data.
    ///
    /// # Safety
    /// The resources are being finalized, and nothing borrows their slots.
    unsafe fn stop_notifying_clients(&self) {
        // SAFETY: Guaranteed by the caller. No collection may be deferred here, as borrow_mut() would.
        for slot in unsafe { &mut *self.slots.as_ptr() } {
            if let Some(resource) = &mut slot.resource {
                resource.image_data_registration = None;
            }
        }
        for slot in self.client_sets.borrow_mut().iter_mut() {
            slot.set = None;
        }
    }

    /// Tells the clients of the resource that its image loaded or changed.
    fn notify_clients(&self, id: ResourceId) {
        let Some(index) = self.live_index(id) else {
            return;
        };
        // NB: A client told before may leave or let another register, so each client slot is read as it is reached.
        let mut client_index = 0;
        loop {
            let (client, image_data) = {
                let slots = self.slots.borrow();
                let slot = &slots[index];
                let Some(resource) = slot
                    .resource
                    .as_ref()
                    .filter(|_| slot.generation.current() == id.generation)
                else {
                    return;
                };
                let Some(&client) = resource.clients.get(client_index) else {
                    return;
                };
                (client, resource.request.image_data())
            };
            if let Some(client) = client {
                self.tell_client(id, client, image_data, true);
            }
            client_index += 1;
        }
    }

    /// Tells the client `client` of the resource `id`, whose image shows `image_data`, that the image loaded or
    /// changed, where `did_update`, and that it became available to report to paint timing, if it did.
    fn tell_client(
        &self,
        id: ResourceId,
        client: ClientRef,
        image_data: Option<DecodedImageDataRef>,
        did_update: bool,
    ) {
        let (image_client, reports_to_paint_timing) = {
            let mut sets = self.client_sets.borrow_mut();
            // NB: A set whose entries are still registering, see create_client_set(), learns of its image data once
            //     they all are.
            let Some(set) = sets[client.set as usize].set.as_mut() else {
                return;
            };
            let entry = &mut set.entries[client.entry as usize];
            let reports = image_data.is_some() && entry.reports_to_paint_timing && !entry.reported_to_paint_timing;
            entry.reported_to_paint_timing |= reports;
            (set.client, reports)
        };
        if !did_update && !reports_to_paint_timing {
            return;
        }
        // A client can drop its set. Hold the key until it returns, without borrowing the slots.
        let key = reports_to_paint_timing.then(|| {
            let slots = self.slots.borrow();
            let resource = slots[id.index as usize]
                .resource
                .as_ref()
                .expect("the resource is live");
            resource.key.clone()
        });
        let update = ImageUpdate {
            entry: client.entry as usize,
            image_data,
            did_update,
            url_for_paint_timing: key.as_ref().map(|key| key.url.as_str()),
        };
        // SAFETY: The client of a live set is live.
        unsafe { image_client.as_ref() }.image_did_update(update);
    }

    /// Register the entry with the live resource and return its client index and the current image data.
    fn register_client(
        this: ResourcesRef,
        vm: &Vm,
        id: ResourceId,
        client: ClientRef,
    ) -> (u32, Option<DecodedImageDataRef>) {
        let index = this.live_index(id).expect("a client registers with a live resource");
        let mut slots = this.slots.borrow_mut(vm);
        let resource = slots[index].resource.as_mut().expect("the slot is live");
        let client_index = match resource.free_client_indices.pop() {
            Some(client_index) => {
                resource.clients[client_index as usize] = Some(client);
                client_index
            }
            None => {
                resource.clients.push(Some(client));
                u32::try_from(resource.clients.len() - 1).expect("a resource has fewer than 2^32 clients")
            }
        };
        resource.client_count += 1;
        Self::register_with_image_data_if_needed(this, vm, id, resource);
        (client_index, resource.request.image_data())
    }

    fn unregister_client(&self, vm: &Vm, id: ResourceId, client_index: u32) {
        let unused = {
            let mut slots = self.slots.borrow_mut(vm);
            let resource = slots[id.index as usize]
                .resource
                .as_mut()
                .expect("a resource with clients is live");
            resource.clients[client_index as usize] = None;
            resource.free_client_indices.push(client_index);
            resource.client_count -= 1;
            if resource.client_count != 0 {
                false
            } else {
                // NB: The image stops animating as its last client leaves.
                resource.image_data_registration = None;
                true
            }
        };
        if unused {
            self.note_unused(vm, id);
        }
    }

    fn live_client_set(&self, id: u64) -> Option<usize> {
        let (index, generation) = (id as u32, (id >> 32) as u32);
        let sets = self.client_sets.borrow();
        let slot = sets.get(index as usize)?;
        (slot.generation.current().to_bits() == generation && slot.set.is_some()).then_some(index as usize)
    }

    /// Registers the resource with the decoded image data of its image, if it has clients and its image loaded, so
    /// that it hears of changes to the image.
    fn register_with_image_data_if_needed(this: ResourcesRef, vm: &Vm, id: ResourceId, resource: &mut Resource) {
        if resource.client_count == 0 || resource.image_data_registration.is_some() {
            return;
        }
        let Some(image_data) = resource.request.image_data() else {
            return;
        };
        let image_data = data_from_ref(image_data);
        let registration = ImageDataRegistration {
            client: Box::new(ImageDataClient {
                resources: this.as_non_null().cast(),
                id,
            }),
            image_data: GcWeak::new(vm.heap(), image_data),
        };
        // NB: The registration ends before the client goes, see ImageDataRegistration.
        register_client(&image_data, registration.tagged_client());
        resource.image_data_registration = Some(registration);
    }

    /// Reuse a live resource or start fetching the image if its URL resolves.
    fn resource_for_image(this: ResourcesRef, vm: &Vm, image: &StyleValueData) -> Option<ResourceId> {
        // A rule shared by many boxes can name the same image over and over. Avoid parsing both
        // URLs and hashing the serialized key again, especially for large data URLs.
        let cached = this
            .last_image
            .borrow()
            .as_ref()
            .and_then(|(source, id)| source.matches(image).then_some(*id));
        if let Some(id) = cached.and_then(|id| this.for_new_user(vm, id)) {
            return Some(id);
        }
        let ResolvedImage { key, source } =
            image_resource_key(image, || this.document.url(), || this.document.base_url())?;
        if let Some(id) = this.find(&key).and_then(|id| this.for_new_user(vm, id)) {
            *this.last_image.borrow_mut() = source.map(|source| (source, id));
            return Some(id);
        }
        let request = Self::fetch_an_external_image_for_a_stylesheet(vm, &this.document, image, &key.url);
        let id = this.add(vm, key, request);
        *this.last_image.borrow_mut() = source.map(|source| (source, id));
        let on_finish = OnceSteps::new(
            vm,
            ImageResourceLoaded {
                captures: LoadCaptures { resources: this, id },
            },
        );
        add_callbacks(vm, request, Some(on_finish), None, None, PixelUse::Drawn, true);
        // Only a new request can have run callbacks since the check for a live resource.
        this.for_new_user(vm, id)
    }

    /// https://drafts.csswg.org/css-images-4/#fetch-an-external-image-for-a-stylesheet
    fn fetch_an_external_image_for_a_stylesheet(
        vm: &Vm,
        document: &CppDocument,
        image: &StyleValueData,
        url: &str,
    ) -> RequestRef {
        // To fetch an external image for a stylesheet, given a <url> url and a CSS declaration block declaration, fetch
        // a style resource given url, with ruleOrDeclaration being declaration, destination "image", CORS mode
        // "no-cors", and processResponse being the following steps given response res and null, failure or a byte
        // stream byteStream:
        // If byteStream is a byte stream, load the image from the byte stream.

        // NB: We can't directly fetch a style resource because we want to make use of shared resource requests to
        //     deduplicate image requests.
        // NB: The image's request keeps the modifiers and the referrer context of its style sheet, but takes the URL it
        //     resolved to, which the CSS image resources of the document key it by.
        let StyleValueData::Image(image) = image else {
            unreachable!("only an image has a resource");
        };
        let resource_context = &image.resource_context;
        let mut context = StyleResourceContext::new(document.relevant_settings_object(), None);
        if resource_context.has_base_url
            && let Some(base_url) = domurl::parse(resource_context.base_url.url_input(), None, None)
        {
            context.base_url = base_url;
            context.sheet_is_origin_clean = resource_context
                .has_parent_style_sheet_origin_clean
                .then_some(resource_context.parent_style_sheet_origin_clean);
        }
        let url = domurl::parse(url, None, None).expect("the URL of an image resource parses");
        let fetch_request =
            context.create_request(url, image.url_modifiers.as_slice(), Destination::Image, Mode::NoCors);
        let request = get_or_create_for_request(vm, document, &fetch_request);

        // NB: A stylesheet's image waits for the fetch without callbacks, or adds them only once the fetch has started,
        //     including a fetch that another user already started.
        request.wait_without_callbacks();
        if request.needs_fetching() {
            SharedResourceRequest::fetch_resource(request, vm, &materialize(&fetch_request));
        }
        request
    }

    /// Tells the clients of the resource that its image loaded, and registers the resource with its image data.
    fn did_load(this: ResourcesRef, vm: &Vm, id: ResourceId) {
        this.notify_clients(id);
        if let Some(index) = this.live_index(id) {
            let mut slots = this.slots.borrow_mut(vm);
            let resource = slots[index].resource.as_mut().expect("the slot is live");
            Self::register_with_image_data_if_needed(this, vm, id, resource);
        }
    }
}

/// See CreateImageClientSet.
///
/// # Safety
///
/// As for CreateImageClientSet.
pub(crate) unsafe fn create_client_set(
    document: &NodeCell,
    client: NonNull<dyn ImageClient>,
    previous: Option<u64>,
    images: &[Option<&StyleValueData>],
    paint_timing_count: usize,
    image_data: &mut [Option<DecodedImageDataRef>],
) -> u64 {
    let vm = Vm::of_this_thread();
    let resources = ensure_resources_of(vm, &document_of(vm, document));
    let set_index = resources.free_client_sets.borrow_mut().pop().unwrap_or_else(|| {
        let mut sets = resources.client_sets.borrow_mut();
        sets.push(ClientSetSlot {
            generation: SmallGenerationCounter::new(),
            set: None,
        });
        u32::try_from(sets.len() - 1).expect("a document has fewer than 2^32 client sets")
    });
    let previous = previous.and_then(|previous| resources.live_client_set(previous));
    let mut entries = SmallVec::with_capacity(images.len());
    for (entry_index, &image) in images.iter().enumerate() {
        let id = image.and_then(|image| CssImageResources::resource_for_image(resources, vm, image));
        let reports_to_paint_timing = entry_index < paint_timing_count;
        let reported_to_paint_timing = reports_to_paint_timing
            && id.is_some()
            && previous.is_some_and(|previous| {
                let sets = resources.client_sets.borrow();
                let previous = sets[previous].set.as_ref().expect("the set is live");
                // NB: Only the background images, the first entries of a set, report to paint timing.
                previous
                    .entries
                    .iter()
                    .take_while(|entry| entry.reports_to_paint_timing)
                    .any(|entry| {
                        entry.reported_to_paint_timing && entry.registration.map(|(previous_id, _)| previous_id) == id
                    })
            });
        let (registration, data) = if let Some(id) = id {
            let client = ClientRef {
                set: set_index,
                entry: u32::try_from(entry_index).expect("a client set has fewer than 2^32 entries"),
            };
            let (index, data) = CssImageResources::register_client(resources, vm, id, client);
            (Some((id, index)), data)
        } else {
            (None, None)
        };
        image_data[entry_index] = data;
        entries.push(ClientEntry {
            registration,
            reports_to_paint_timing,
            reported_to_paint_timing,
        });
    }
    let generation = {
        let mut sets = resources.client_sets.borrow_mut();
        let slot = &mut sets[set_index as usize];
        slot.set = Some(ClientSet { client, entries });
        slot.generation.current()
    };
    // Paint timing is told of the images that are available already.
    for (entry_index, &image_data) in image_data.iter().enumerate().take(paint_timing_count) {
        let registration = {
            let sets = resources.client_sets.borrow();
            sets[set_index as usize].set.as_ref().expect("the set is live").entries[entry_index].registration
        };
        if let Some((id, _)) = registration {
            let client = ClientRef {
                set: set_index,
                entry: entry_index as u32,
            };
            resources.tell_client(id, client, image_data, false);
        }
    }
    (u64::from(generation.to_bits()) << 32) | u64::from(set_index)
}

/// Drops the client set of the document that `id` names, which unregisters its entries from their resources.
pub(crate) fn drop_client_set(document: &NodeCell, id: u64) {
    let vm = Vm::of_this_thread();
    let Some(resources) = resources_of(&document_of(vm, document)) else {
        return;
    };
    let Some(index) = resources.live_client_set(id) else {
        return;
    };
    let set = {
        let slot = &mut resources.client_sets.borrow_mut()[index];
        // NB: As for the slot of a resource, see CssImageResources::remove().
        if slot.generation.advance() == SmallGenerationAdvance::New {
            resources.free_client_sets.borrow_mut().push(index as u32);
        }
        slot.set.take().expect("the set is live")
    };
    for (id, client_index) in set.entries.iter().filter_map(|entry| entry.registration) {
        resources.unregister_client(vm, id, client_index);
    }
}

/// Removes the resources of the document whose last client left since the rendering was last updated, and that took no
/// new client since.
pub(crate) fn remove_unused_image_resources(vm: &Vm, document: &CppDocument) {
    if let Some(resources) = resources_of(document) {
        resources.remove_unused(vm);
    }
}

/// The image data that the resources of the document show, which keeps the requests that hold it from being pruned.
pub(crate) fn image_data_shown_by_css(document: &CppDocument) -> HashSet<NonNull<c_void>> {
    let Some(resources) = resources_of(document) else {
        return HashSet::new();
    };
    let slots = resources.slots.borrow();
    slots
        .iter()
        .filter_map(|slot| slot.resource.as_ref())
        // NB: Image data that a resource is registered with has a client, so its request is not pruned anyway.
        .filter(|resource| resource.image_data_registration.is_none())
        .filter_map(|resource| resource.request.image_data())
        .map(DecodedImageDataRef::cell)
        .collect()
}

/// Tells the resource whose registration with the decoded image data of its image has the client `client`, with the
/// lowest bit of its address set, that the image changed.
///
/// # Safety
///
/// `client` must be the tagged address of the client of a live registration.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_css_image_resources_image_data_did_update(client: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller: the registration, and so the resources that hold it, are live.
    let client = unsafe { &*client.as_ptr().cast::<u8>().wrapping_sub(1).cast::<ImageDataClient>() };
    // SAFETY: The resources hold the registration, so they are live.
    let resources: ResourcesRef = unsafe { Gc::from_non_null(client.resources.cast()) };
    resources.notify_clients(client.id);
}

/// The document of the resource whose registration with the decoded image data of its image has the client `client`.
///
/// # Safety
///
/// As for [`web_rust_css_image_resources_image_data_did_update`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_css_image_resources_document(client: NonNull<c_void>) -> *mut c_void {
    // SAFETY: Guaranteed by the caller: the registration, and so the resources that hold it, are live.
    let client = unsafe { &*client.as_ptr().cast::<u8>().wrapping_sub(1).cast::<ImageDataClient>() };
    // SAFETY: The resources hold the registration, so they are live.
    let resources: ResourcesRef = unsafe { Gc::from_non_null(client.resources.cast()) };
    resources.document.as_ptr()
}

/// When the image resource has finished decoding.
#[derive(Clone, Trace)]
struct ImageResourceLoaded {
    captures: LoadCaptures,
}

impl WaitingSteps for ImageResourceLoaded {
    fn run(self, vm: &Vm) {
        let Self { captures } = self;
        CssImageResources::did_load(captures.resources, vm, captures.id);
    }
}
