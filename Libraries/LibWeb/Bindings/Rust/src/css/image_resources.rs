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
use core::hash::{BuildHasher, Hash, Hasher};
use core::ptr::NonNull;
use std::collections::HashMap;
use std::collections::hash_map::RandomState;

use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, GcWeak, Trace, Visitor, Vm};

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::promise::OnceSteps;
use crate::html::decoded_image_data::{
    DecodedImageData, web_rust_decoded_image_data_register_client, web_rust_decoded_image_data_unregister_client,
};
use crate::html::shared_resource_request::{RequestRef, add_callbacks, request_from_cell};

unsafe extern "C" {
    /// Prunes the image resource caches of the document.
    fn web_html_shared_resource_request_prune_image_resource_caches(document: *mut c_void);
}

/// Tells the owner of a client set that the image of its entry `entry` loaded or changed, where `flags` has
/// CLIENT_DID_UPDATE set, or became available to report to paint timing, where it has CLIENT_REPORT_TO_PAINT_TIMING
/// set. The image shows `image_data`, an HTML::DecodedImageData, or nothing where it could not be decoded, and its URL
/// is `url_length` UTF-8 bytes at `url`, which live for the call.
type ClientSetHandler = unsafe extern "C" fn(
    owner: NonNull<c_void>,
    entry: u32,
    image_data: *mut c_void,
    url: *const u8,
    url_length: usize,
    flags: u8,
);

pub const CLIENT_DID_UPDATE: u8 = 1 << 0;
pub const CLIENT_REPORT_TO_PAINT_TIMING: u8 = 1 << 1;

/// How many resources without clients wait for a new client before the first of them go.
const UNUSED_RESOURCE_LIMIT: usize = 32;

/// What names a resource of a document while it lives: its slot and the generation of the slot then, so that the name
/// of a resource that went never names the one that takes its slot next. Zero names none.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ResourceId(u64);

impl ResourceId {
    const NONE: Self = Self(0);

    fn new(index: u32, generation: u32) -> Self {
        Self((u64::from(generation) << 32) | u64::from(index))
    }

    fn index(self) -> u32 {
        self.0 as u32
    }

    fn generation(self) -> u32 {
        (self.0 >> 32) as u32
    }
}

/// What tells the resources of a document apart: the URL the url() value resolves to, and the values of its request
/// modifiers, which set the mode, credentials mode, integrity metadata and referrer policy of the request. Only url()
/// values with the same key share a resource, so that each of them gets the checks for its own kind of request.
struct ResourceKey {
    /// The serialization of the URL, in UTF-8.
    url: Box<[u8]>,
    /// The CSS::CrossOriginModifierValue plus one, or 0 for none.
    cross_origin: u8,
    integrity: Option<Box<[u16]>>,
    /// The CSS::ReferrerPolicyModifierValue plus one, or 0 for none.
    referrer_policy: u8,
}

/// A key as C++ lends it for a call.
#[derive(Clone, Copy)]
struct BorrowedKey<'a> {
    url: &'a [u8],
    cross_origin: u8,
    integrity: Option<&'a [u16]>,
    referrer_policy: u8,
}

impl BorrowedKey<'_> {
    fn hash_with(self, hasher_builder: &RandomState) -> u64 {
        let mut hasher = hasher_builder.build_hasher();
        self.url.hash(&mut hasher);
        self.cross_origin.hash(&mut hasher);
        self.integrity.hash(&mut hasher);
        self.referrer_policy.hash(&mut hasher);
        hasher.finish()
    }

    fn matches(self, key: &ResourceKey) -> bool {
        *self.url == *key.url
            && self.cross_origin == key.cross_origin
            && self.integrity == key.integrity.as_deref()
            && self.referrer_policy == key.referrer_policy
    }

    fn to_owned(self) -> ResourceKey {
        ResourceKey {
            url: self.url.into(),
            cross_origin: self.cross_origin,
            integrity: self.integrity.map(Into::into),
            referrer_policy: self.referrer_policy,
        }
    }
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
            web_rust_decoded_image_data_unregister_client(&image_data, self.tagged_client());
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
    owner: NonNull<c_void>,
    handler: ClientSetHandler,
    entries: Vec<ClientEntry>,
}

struct ClientSetSlot {
    generation: u32,
    set: Option<ClientSet>,
}

struct Resource {
    key: ResourceKey,
    hash: u64,
    /// The next resource whose key has the same hash.
    next_with_same_hash: Option<u32>,
    request: RequestRef,
    /// The clients registered with the resource, or none where one left.
    clients: Vec<Option<ClientRef>>,
    /// The indices of the clients that left.
    free_client_indices: Vec<u32>,
    client_count: u32,
    image_data_registration: Option<ImageDataRegistration>,
}

struct Slot {
    generation: u32,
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
    document: CppCell,
    slots: GcRefCell<Vec<Slot>>,
    free_slots: RefCell<Vec<u32>>,
    /// The slot of the first resource whose key has the hash.
    by_hash: RefCell<HashMap<u64, u32>>,
    hasher_builder: RandomState,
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

static CSS_IMAGE_RESOURCES_CLASS: EmbedderClass<CssImageResources> = EmbedderClass::new("CssImageResources");

impl EmbedderValue for CssImageResources {
    const CLASS: &'static EmbedderClass<Self> = &CSS_IMAGE_RESOURCES_CLASS;
}

type ResourcesRef = Gc<EmbedderCell<CssImageResources>>;

/// What a resource tells its clients with once its image loads.
#[derive(Clone, Copy, Trace)]
struct LoadCaptures {
    resources: ResourcesRef,
    #[gc(untraced)]
    id: u64,
}

impl CssImageResources {
    fn live_index(&self, id: ResourceId) -> Option<usize> {
        let slots = self.slots.borrow();
        let slot = slots.get(id.index() as usize)?;
        (slot.generation == id.generation() && slot.resource.is_some()).then_some(id.index() as usize)
    }

    fn find(&self, key: BorrowedKey<'_>) -> Option<ResourceId> {
        let hash = key.hash_with(&self.hasher_builder);
        let slots = self.slots.borrow();
        let mut index = *self.by_hash.borrow().get(&hash)?;
        loop {
            let slot = &slots[index as usize];
            let resource = slot.resource.as_ref().expect("a hash names a live resource");
            if resource.hash == hash && key.matches(&resource.key) {
                return Some(ResourceId::new(index, slot.generation));
            }
            index = resource.next_with_same_hash?;
        }
    }

    /// The resource `id` names, for a new client: none where it went, or where it has no clients and its fetch was
    /// stopped, as that fetch never loads the image.
    fn for_new_user(&self, vm: &Vm, id: ResourceId) -> ResourceId {
        let Some(index) = self.live_index(id) else {
            return ResourceId::NONE;
        };
        // NB: A resource that waits for a new client, see note_unused(), is not taken once its fetch was stopped. The
        //     new client fetches the image anew, as it did when the resource went with its last client.
        let is_stopped_without_clients = {
            let slots = self.slots.borrow();
            let resource = slots[index].resource.as_ref().expect("the slot is live");
            resource.client_count == 0 && resource.request.is_stopped()
        };
        if is_stopped_without_clients {
            self.remove(vm, id);
            return ResourceId::NONE;
        }
        id
    }

    fn add(&self, vm: &Vm, key: BorrowedKey<'_>, request: RequestRef) -> ResourceId {
        debug_assert!(
            self.find(key).is_none(),
            "the caller adds only a resource that is not there yet"
        );
        let hash = key.hash_with(&self.hasher_builder);
        let mut slots = self.slots.borrow_mut(vm);
        let index = self.free_slots.borrow_mut().pop().unwrap_or_else(|| {
            slots.push(Slot {
                generation: 0,
                resource: None,
            });
            u32::try_from(slots.len() - 1).expect("a document has fewer than 2^32 CSS image resources")
        });
        let mut by_hash = self.by_hash.borrow_mut();
        let slot = &mut slots[index as usize];
        // NB: A generation is never zero, so neither is the name of a resource.
        slot.generation = slot.generation.wrapping_add(1).max(1);
        slot.resource = Some(Resource {
            key: key.to_owned(),
            hash,
            next_with_same_hash: by_hash.insert(hash, index),
            request,
            clients: Vec::new(),
            free_client_indices: Vec::new(),
            client_count: 0,
            image_data_registration: None,
        });
        ResourceId::new(index, slot.generation)
    }

    fn remove(&self, vm: &Vm, id: ResourceId) {
        let mut slots = self.slots.borrow_mut(vm);
        let index = id.index();
        let resource = slots[index as usize].resource.take().expect("the resource is live");
        let mut by_hash = self.by_hash.borrow_mut();
        // Unlink the resource from the resources whose keys have the same hash.
        let head = by_hash.get(&resource.hash).copied().expect("a live resource is linked");
        if head == index {
            match resource.next_with_same_hash {
                Some(next) => by_hash.insert(resource.hash, next),
                None => by_hash.remove(&resource.hash),
            };
        } else {
            let mut previous = head;
            loop {
                let previous_resource = slots[previous as usize]
                    .resource
                    .as_mut()
                    .expect("a linked resource is live");
                if previous_resource.next_with_same_hash == Some(index) {
                    previous_resource.next_with_same_hash = resource.next_with_same_hash;
                    break;
                }
                previous = previous_resource
                    .next_with_same_hash
                    .expect("a live resource is linked");
            }
        }
        self.free_slots.borrow_mut().push(index);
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
            // SAFETY: The document is live.
            unsafe { web_html_shared_resource_request_prune_image_resource_caches(self.document.as_ptr()) };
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
                let Some(resource) = slot.resource.as_ref().filter(|_| slot.generation == id.generation()) else {
                    return;
                };
                let Some(&client) = resource.clients.get(client_index) else {
                    return;
                };
                (client, resource.request.image_data())
            };
            if let Some(client) = client {
                self.tell_client(id, client, image_data, CLIENT_DID_UPDATE);
            }
            client_index += 1;
        }
    }

    /// Tells the client `client` of the resource `id`, whose image shows `image_data`, what `flags` says, and that the
    /// image became available to report to paint timing, if it did.
    fn tell_client(&self, id: ResourceId, client: ClientRef, image_data: Option<NonNull<c_void>>, mut flags: u8) {
        let (owner, handler) = {
            let mut sets = self.client_sets.borrow_mut();
            // NB: A set whose entries are still registering, see web_rust_css_image_resources_create_client_set(),
            //     learns of its image data once they all are.
            let Some(set) = sets[client.set as usize].set.as_mut() else {
                return;
            };
            let entry = &mut set.entries[client.entry as usize];
            if image_data.is_some() && entry.reports_to_paint_timing && !entry.reported_to_paint_timing {
                entry.reported_to_paint_timing = true;
                flags |= CLIENT_REPORT_TO_PAINT_TIMING;
            }
            (set.owner, set.handler)
        };
        if flags == 0 {
            return;
        }
        // NB: The URL is copied only for paint timing, which is told of an image once.
        let url = if flags & CLIENT_REPORT_TO_PAINT_TIMING != 0 {
            let slots = self.slots.borrow();
            let resource = slots[id.index() as usize]
                .resource
                .as_ref()
                .expect("the resource is live");
            resource.key.url.to_vec()
        } else {
            Vec::new()
        };
        let image_data = image_data.map_or(core::ptr::null_mut(), NonNull::as_ptr);
        // SAFETY: The owner of a live set is live, and the image data, if any, is kept alive by the request.
        unsafe { handler(owner, client.entry, image_data, url.as_ptr(), url.len(), flags) };
    }

    /// Registers the entry `entry` of the client set in the slot `set` with the live resource `id`, and answers what
    /// the entry is among its clients.
    fn register_client(this: ResourcesRef, vm: &Vm, id: ResourceId, client: ClientRef) -> u32 {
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
        drop(slots);
        Self::register_with_image_data_if_needed(this, vm, id);
        client_index
    }

    fn unregister_client(&self, vm: &Vm, id: ResourceId, client_index: u32) {
        let unused = {
            let mut slots = self.slots.borrow_mut(vm);
            let resource = slots[id.index() as usize]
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
        (slot.generation == generation && slot.set.is_some()).then_some(index as usize)
    }

    /// Registers the resource with the decoded image data of its image, if it has clients and its image loaded, so
    /// that it hears of changes to the image.
    fn register_with_image_data_if_needed(this: ResourcesRef, vm: &Vm, id: ResourceId) {
        let Some(index) = this.live_index(id) else {
            return;
        };
        let mut slots = this.slots.borrow_mut(vm);
        let resource = slots[index].resource.as_mut().expect("the slot is live");
        if resource.client_count == 0 || resource.image_data_registration.is_some() {
            return;
        }
        let Some(image_data) = resource.request.image_data() else {
            return;
        };
        // SAFETY: The image data of a request is a live HTML::DecodedImageData.
        let image_data: Gc<EmbedderCell<DecodedImageData>> = unsafe { Gc::from_non_null(image_data.cast()) };
        let registration = ImageDataRegistration {
            client: Box::new(ImageDataClient {
                resources: this.as_non_null().cast(),
                id,
            }),
            image_data: GcWeak::new(vm.heap(), image_data),
        };
        // SAFETY: The registration ends before the client goes, see ImageDataRegistration.
        unsafe { web_rust_decoded_image_data_register_client(&image_data, registration.tagged_client()) };
        resource.image_data_registration = Some(registration);
    }

    /// Tells the clients of the resource that its image loaded, and registers the resource with its image data.
    fn did_load(this: ResourcesRef, vm: &Vm, id: ResourceId) {
        this.notify_clients(id);
        Self::register_with_image_data_if_needed(this, vm, id);
    }
}

/// The resources that C++ lends for the length of a call, and the VM whose heap they live in.
fn lent(resources: &EmbedderCell<CssImageResources>) -> (&Vm, ResourcesRef) {
    // SAFETY: The reference is to a live cell, which lives in the heap of its VM.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(core::ptr::from_ref(resources).cast()) };
    (vm, Gc::from_ref(resources))
}

/// A key whose URL is `url_length` UTF-8 bytes at `url`, and whose integrity metadata, where `has_integrity` says it
/// has some, is `integrity_length` UTF-16 code units at `integrity`.
///
/// # Safety
///
/// The pointers must point at that many code units, which stay alive for `'a`.
unsafe fn borrowed_key<'a>(
    url: *const u8,
    url_length: usize,
    cross_origin: u8,
    has_integrity: bool,
    integrity: *const u16,
    integrity_length: usize,
    referrer_policy: u8,
) -> BorrowedKey<'a> {
    BorrowedKey {
        // SAFETY: Guaranteed by the caller.
        url: unsafe { ak::slice_from_raw_parts(url, url_length) },
        cross_origin,
        // SAFETY: Guaranteed by the caller.
        integrity: has_integrity.then(|| unsafe { ak::slice_from_raw_parts(integrity, integrity_length) }),
        referrer_policy,
    }
}

/// New CSS image resources for the document, which the document holds.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_css_image_resources_create(document: &LentCppCell<cpp_class::Document>) -> NonNull<c_void> {
    let resources = CSS_IMAGE_RESOURCES_CLASS.allocate(document.vm(), |_| CssImageResources {
        document: CppCell::from_lent(document),
        slots: GcRefCell::new(Vec::new()),
        free_slots: RefCell::new(Vec::new()),
        by_hash: RefCell::new(HashMap::new()),
        hasher_builder: RandomState::new(),
        unused: RefCell::new(Vec::new()),
        client_sets: RefCell::new(Vec::new()),
        free_client_sets: RefCell::new(Vec::new()),
    });
    NonNull::new(resources.as_ptr().cast()).expect("a cell is not null")
}

/// The resource `id` names, which a style value took for a client before, and which a new client may take while it
/// has clients, or 0 where there is none to take.
/// NB: A resource whose clients all left names the URL that the value resolved to back then, which a change of the base
///     URL since may have made another one, so the new client looks the resource up by the URL the value resolves to
///     now.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_css_image_resources_resource_for_new_user(
    resources: &EmbedderCell<CssImageResources>,
    id: u64,
) -> u64 {
    let (vm, resources) = lent(resources);
    let Some(index) = resources.live_index(ResourceId(id)) else {
        return 0;
    };
    let has_clients = resources.slots.borrow()[index]
        .resource
        .as_ref()
        .is_some_and(|resource| resource.client_count != 0);
    if !has_clients {
        return 0;
    }
    resources.for_new_user(vm, ResourceId(id)).0
}

/// The resource of the key, which a new client may take, or 0 where there is none to take. The URL of the key is
/// `url_length` UTF-8 bytes at `url`, and its integrity metadata, where `has_integrity` says it has some,
/// `integrity_length` UTF-16 code units at `integrity`.
///
/// # Safety
///
/// The pointers must point at that many code units, which stay alive for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_css_image_resources_resource_for_new_user_with_key(
    resources: &EmbedderCell<CssImageResources>,
    url: *const u8,
    url_length: usize,
    cross_origin: u8,
    has_integrity: bool,
    integrity: *const u16,
    integrity_length: usize,
    referrer_policy: u8,
) -> u64 {
    let (vm, resources) = lent(resources);
    // SAFETY: Guaranteed by the caller.
    let key = unsafe {
        borrowed_key(
            url,
            url_length,
            cross_origin,
            has_integrity,
            integrity,
            integrity_length,
            referrer_policy,
        )
    };
    resources
        .find(key)
        .map_or(ResourceId::NONE, |id| resources.for_new_user(vm, id))
        .0
}

/// Adds the resource of the key, which must not be there yet, for `request`, an HTML::SharedResourceRequest, and
/// answers what names it. The key is as for web_rust_css_image_resources_resource_for_new_user_with_key().
///
/// # Safety
///
/// The pointers must be as for web_rust_css_image_resources_resource_for_new_user_with_key(), and `request` must be a
/// live request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_css_image_resources_add(
    resources: &EmbedderCell<CssImageResources>,
    url: *const u8,
    url_length: usize,
    cross_origin: u8,
    has_integrity: bool,
    integrity: *const u16,
    integrity_length: usize,
    referrer_policy: u8,
    request: NonNull<c_void>,
) -> u64 {
    let (vm, resources) = lent(resources);
    // SAFETY: Guaranteed by the caller.
    let key = unsafe {
        borrowed_key(
            url,
            url_length,
            cross_origin,
            has_integrity,
            integrity,
            integrity_length,
            referrer_policy,
        )
    };
    // SAFETY: Guaranteed by the caller.
    let request = unsafe { request_from_cell(request) };
    let id = resources.add(vm, key, request);
    let on_finish = OnceSteps::new(vm, LoadCaptures { resources, id: id.0 }, |vm, captures| {
        CssImageResources::did_load(captures.resources, vm, ResourceId(captures.id));
    });
    add_callbacks(vm, request, Some(on_finish), None, None, true);
    id.0
}

/// A new client set of `owner`, whose handler is `handler`, with one entry for each of the `count` resources at `ids`,
/// or for no resource where an id is 0, and answers what names it. Paint timing is told of the images of the first
/// `paint_timing_count` entries once they are available, but not of those whose resources an entry of the set
/// `previous`, if it is live, already told it of. `image_data` is given the image data of each entry,
/// an HTML::DecodedImageData, or null where it has none yet.
///
/// # Safety
///
/// `ids` and `image_data` must point at `count` values, and `owner` must stay live until the set is dropped.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_css_image_resources_create_client_set(
    resources: &EmbedderCell<CssImageResources>,
    owner: NonNull<c_void>,
    handler: ClientSetHandler,
    previous: u64,
    ids: *const u64,
    count: usize,
    paint_timing_count: usize,
    image_data: *mut *mut c_void,
) -> u64 {
    let (vm, resources) = lent(resources);
    // SAFETY: Guaranteed by the caller.
    let ids = unsafe { ak::slice_from_raw_parts(ids, count) };
    // SAFETY: Guaranteed by the caller.
    let image_data = unsafe { ak::slice_from_raw_parts_mut(image_data, count) };
    let set_index = resources.free_client_sets.borrow_mut().pop().unwrap_or_else(|| {
        let mut sets = resources.client_sets.borrow_mut();
        sets.push(ClientSetSlot {
            generation: 0,
            set: None,
        });
        u32::try_from(sets.len() - 1).expect("a document has fewer than 2^32 client sets")
    });
    let previous = resources.live_client_set(previous);
    let mut entries = Vec::with_capacity(count);
    for (entry_index, &id) in ids.iter().enumerate() {
        let id = resources.for_new_user(vm, ResourceId(id));
        let reports_to_paint_timing = entry_index < paint_timing_count;
        let reported_to_paint_timing = reports_to_paint_timing
            && id != ResourceId::NONE
            && previous.is_some_and(|previous| {
                let sets = resources.client_sets.borrow();
                let previous = sets[previous].set.as_ref().expect("the set is live");
                // NB: Only the background images, the first entries of a set, report to paint timing.
                previous
                    .entries
                    .iter()
                    .take_while(|entry| entry.reports_to_paint_timing)
                    .any(|entry| {
                        entry.reported_to_paint_timing
                            && entry.registration.is_some_and(|(previous_id, _)| previous_id == id)
                    })
            });
        let registration = (id != ResourceId::NONE).then(|| {
            let client = ClientRef {
                set: set_index,
                entry: u32::try_from(entry_index).expect("a client set has fewer than 2^32 entries"),
            };
            (id, CssImageResources::register_client(resources, vm, id, client))
        });
        image_data[entry_index] = registration
            .and_then(|(id, _)| {
                let slots = resources.slots.borrow();
                slots[id.index() as usize]
                    .resource
                    .as_ref()
                    .and_then(|resource| resource.request.image_data())
            })
            .map_or(core::ptr::null_mut(), NonNull::as_ptr);
        entries.push(ClientEntry {
            registration,
            reports_to_paint_timing,
            reported_to_paint_timing,
        });
    }
    let generation = {
        let mut sets = resources.client_sets.borrow_mut();
        let slot = &mut sets[set_index as usize];
        // NB: A generation is never zero, so neither is the name of a set.
        slot.generation = slot.generation.wrapping_add(1).max(1);
        slot.set = Some(ClientSet {
            owner,
            handler,
            entries,
        });
        slot.generation
    };
    // Paint timing is told of the images that are available already.
    for (entry_index, image_data) in image_data.iter().enumerate().take(paint_timing_count) {
        let registration = {
            let sets = resources.client_sets.borrow();
            sets[set_index as usize].set.as_ref().expect("the set is live").entries[entry_index].registration
        };
        if let (Some((id, _)), Some(image_data)) = (registration, NonNull::new(*image_data)) {
            let client = ClientRef {
                set: set_index,
                entry: entry_index as u32,
            };
            resources.tell_client(id, client, Some(image_data), 0);
        }
    }
    (u64::from(generation) << 32) | u64::from(set_index)
}

/// Drops the client set `id` names, which unregisters its entries from their resources.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_css_image_resources_drop_client_set(resources: &EmbedderCell<CssImageResources>, id: u64) {
    let (vm, resources) = lent(resources);
    let Some(index) = resources.live_client_set(id) else {
        return;
    };
    let set = resources.client_sets.borrow_mut()[index]
        .set
        .take()
        .expect("the set is live");
    resources.free_client_sets.borrow_mut().push(index as u32);
    for (id, client_index) in set.entries.iter().filter_map(|entry| entry.registration) {
        resources.unregister_client(vm, id, client_index);
    }
}

/// Removes the resources whose last client left since the rendering was last updated, and that took no new client
/// since.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_css_image_resources_remove_unused(resources: &EmbedderCell<CssImageResources>) {
    let (vm, resources) = lent(resources);
    resources.remove_unused(vm);
}

/// The image data that the resources show, which keeps the requests that hold it from being pruned. A prune of the
/// image cache collects it once, and asks it about each request it may prune.
pub struct ShownImageData(std::collections::HashSet<NonNull<c_void>>);

/// The image data that the resources show, whose ownership passes to the caller, or null where they show none.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_css_image_resources_shown_image_data(
    resources: &EmbedderCell<CssImageResources>,
) -> *mut ShownImageData {
    let (_, resources) = lent(resources);
    // NB: The chains of resources with the same key hash link every live resource, including those that wait to be
    //     removed as unused, and none of the slots that resources left.
    let slots = resources.slots.borrow();
    let mut shown = std::collections::HashSet::new();
    for &head in resources.by_hash.borrow().values() {
        let mut index = Some(head);
        while let Some(current) = index {
            let resource = slots[current as usize]
                .resource
                .as_ref()
                .expect("a linked resource is live");
            // NB: Image data that a resource is registered with has a client, so its request is not pruned anyway.
            if resource.image_data_registration.is_none()
                && let Some(image_data) = resource.request.image_data()
            {
                shown.insert(image_data);
            }
            index = resource.next_with_same_hash;
        }
    }
    if shown.is_empty() {
        return core::ptr::null_mut();
    }
    Box::into_raw(Box::new(ShownImageData(shown)))
}

/// Whether `shown` holds the image data of `request`, an HTML::SharedResourceRequest.
///
/// # Safety
///
/// `shown` must be live, as web_rust_css_image_resources_shown_image_data() made it, and `request` a live request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_css_image_resources_shows_image_data_of(
    shown: &ShownImageData,
    request: NonNull<c_void>,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let request = unsafe { request_from_cell(request) };
    request
        .image_data()
        .is_some_and(|image_data| shown.0.contains(&image_data))
}

/// Destroys `shown`.
///
/// # Safety
///
/// `shown` must be what web_rust_css_image_resources_shown_image_data() made, and is not used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_css_image_resources_destroy_shown_image_data(shown: NonNull<ShownImageData>) {
    // SAFETY: Guaranteed by the caller.
    drop(unsafe { Box::from_raw(shown.as_ptr()) });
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
