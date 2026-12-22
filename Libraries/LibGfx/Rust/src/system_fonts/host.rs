/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Answers the connections of the other processes to the font service, on one thread.

use super::catalog::FaceId;
use super::into_raw_file;
use super::ipc_types::font_server::messages;
use super::ipc_types::{font_client, font_server};
use super::service::{FontService, GENERATION};
use crate::face::FfiFaceStyle;
use crate::font_database::FallbackQuery;
use ak::{Span, Utf16FlyString};
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libipc_rust::DispatcherSlot;
use libipc_rust::TransportHandle;
use libipc_rust::connection::DispatchStatus;
use libipc_rust::transport::Transport;
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, with_transport_handle_for_cpp};
use libipc_rust::wire::{Misbehavior, Utf8String, Utf16String};
use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ConnectionId(u64);

enum HostEvent {
    Connect(Transport),
    MessagesArrived(ConnectionId),
    Quit,
}

type FontServerConnection = DispatcherSlot<font_server::Endpoint, font_client::Endpoint>;

struct Questions(Arc<FontService>);

fn name_from_wire(name: &Utf8String) -> Utf16FlyString {
    Utf16FlyString::from_utf8(&String::from_utf8_lossy(name.as_bytes()))
}

impl font_server::Handler for Questions {
    fn open_font(&mut self, message: messages::OpenFont) -> Result<messages::OpenFontResponse, Misbehavior> {
        let font = self.0.open_font(message.generation, FaceId(message.face_id));
        Ok(messages::OpenFontResponse { font })
    }

    fn match_font(&mut self, message: messages::MatchFont) -> Result<messages::MatchFontResponse, Misbehavior> {
        let style = FfiFaceStyle {
            weight: message.weight,
            width: message.width,
            slope: message.slope,
        };
        let font = self.0.match_font(name_from_wire(&message.family), style);
        Ok(messages::MatchFontResponse { font })
    }

    fn match_local_font(
        &mut self,
        message: messages::MatchLocalFont,
    ) -> Result<messages::MatchLocalFontResponse, Misbehavior> {
        let font = self.0.match_local_font(&name_from_wire(&message.name));
        Ok(messages::MatchLocalFontResponse { font })
    }

    fn match_font_for_code_point(
        &mut self,
        message: messages::MatchFontForCodePoint,
    ) -> Result<messages::MatchFontForCodePointResponse, Misbehavior> {
        let font = self.0.match_font_for_code_point(FallbackQuery {
            code_point: message.code_point,
            base_family: name_from_wire(&message.base_family),
            style: FfiFaceStyle {
                weight: message.weight,
                width: message.width,
                slope: message.slope,
            },
            prefer_color_emoji: message.prefer_color_emoji,
        });
        Ok(messages::MatchFontForCodePointResponse { font })
    }

    fn resolve_family(
        &mut self,
        message: messages::ResolveFamily,
    ) -> Result<messages::ResolveFamilyResponse, Misbehavior> {
        let resolved_family = self
            .0
            .resolve_family(&name_from_wire(&message.family), message.weight, message.slope)
            .map(|family| Utf16String(family.to_utf16().into_owned()));
        Ok(messages::ResolveFamilyResponse { resolved_family })
    }
}

fn answer_connections(mut questions: Questions, events: &Receiver<HostEvent>, sender: &Sender<HostEvent>) {
    let mut connections = HashMap::<ConnectionId, FontServerConnection>::new();
    let mut next_connection_id = ConnectionId(0);
    for event in events {
        match event {
            HostEvent::Connect(transport) => {
                let id = next_connection_id;
                next_connection_id.0 += 1;
                let sender = sender.clone();
                let (_, connection) = DispatcherSlot::connect(transport, move || {
                    // NB: Nobody receives the event once the host has quit, which closes the connection too.
                    let _ = sender.send(HostEvent::MessagesArrived(id));
                });
                connections.insert(id, connection);
            }
            HostEvent::MessagesArrived(id) => {
                let Some(connection) = connections.get(&id) else {
                    continue;
                };
                if matches!(connection.dispatch_arrived(&mut questions), DispatchStatus::Closed) {
                    connections.remove(&id);
                }
            }
            HostEvent::Quit => break,
        }
    }
}

/// The font service of the UI process, and the thread that answers from it.
pub struct FontServiceHost {
    service: Arc<FontService>,
    events: Sender<HostEvent>,
    /// The thread has a reference to the service, so the service outlives every question.
    thread: Option<JoinHandle<()>>,
}

impl FontServiceHost {
    fn new(service: Arc<FontService>) -> Self {
        let (events, receiver) = channel();
        let thread = std::thread::Builder::new()
            .name("Font service host".to_string())
            .spawn({
                let (questions, events) = (Questions(service.clone()), events.clone());
                move || answer_connections(questions, &receiver, &events)
            })
            .expect("the system has room for a thread");
        Self {
            service,
            events,
            thread: Some(thread),
        }
    }

    /// Opens a connection to the service, and gives its other end.
    fn connect(&self) -> io::Result<TransportHandle> {
        let (transport, other_end) = Transport::create_paired()?;
        self.events
            .send(HostEvent::Connect(transport))
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        Ok(TransportHandle(other_end))
    }
}

impl Drop for FontServiceHost {
    fn drop(&mut self) {
        let _ = self.events.send(HostEvent::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Serves the installed fonts and the ones in the additional directories, until the caller destroys the host.
#[unsafe(no_mangle)]
pub extern "C" fn font_service_rust_create(additional_directories: Span<Span<u8>>) -> *mut FontServiceHost {
    let additional_directories = additional_directories
        .as_slice()
        .iter()
        .map(|path| path.as_slice().to_vec())
        .collect();
    let service = FontService::new(additional_directories);
    Box::into_raw(Box::new(FontServiceHost::new(Arc::new(service))))
}

/// # Safety
/// `host` must come from `font_service_rust_create()`, and must not be used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn font_service_rust_destroy(host: *mut FontServiceHost) {
    // SAFETY: Guaranteed by the caller.
    drop(unsafe { Box::from_raw(host) });
}

/// Opens a connection to the service, and hands its other end to `receive`. Returns false if that fails.
///
/// # Safety
/// `receive` must take over the transport handle that it gets with the receiver.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn font_service_rust_connect(
    host: &FontServiceHost,
    receiver: *mut c_void,
    receive: unsafe extern "C" fn(receiver: *mut c_void, handle: FfiTransportHandle),
) -> bool {
    let Ok(handle) = host.connect() else {
        return false;
    };
    // SAFETY: Guaranteed by the caller.
    with_transport_handle_for_cpp(handle, |handle| unsafe { receive(receiver, handle) });
    true
}

/// Writes a file descriptor of the catalog, or a handle on Windows, that the caller takes over, with the size and the
/// generation of the catalog. Waits until the fonts are listed. Returns false if the catalog cannot be shared.
#[unsafe(no_mangle)]
pub extern "C" fn font_service_rust_clone_catalog(
    host: &FontServiceHost,
    file: &mut isize,
    size: &mut u64,
    generation: &mut u64,
) -> bool {
    let Ok(AnonymousBuffer {
        shared_memory: Some((catalog_size, catalog)),
    }) = host.service.clone_catalog()
    else {
        return false;
    };
    *file = into_raw_file(catalog);
    *size = catalog_size;
    *generation = GENERATION;
    true
}

#[cfg(all(test, feature = "link-harfbuzz"))]
mod tests {
    use super::*;
    use crate::font_database::{FamilyFace, SystemFontProvider};
    use crate::system_fonts::client::FontServiceClient;
    use crate::system_fonts::shared_font_provider::{FontServer, SharedFontProvider};
    use crate::system_fonts::test_support::font_directory;

    const REGULAR: FfiFaceStyle = FfiFaceStyle {
        weight: 400,
        width: 5,
        slope: 0,
    };

    // The last of these has no font.
    const CODE_POINTS: [u32; 4] = [0x41, 0x4E2D, 0x416, 0x5D0];

    fn new_host() -> FontServiceHost {
        FontServiceHost::new(Arc::new(FontService::new(vec![font_directory()])))
    }

    fn new_client(host: &FontServiceHost) -> FontServiceClient {
        FontServiceClient::new(Transport::from_handle(host.connect().unwrap().0).unwrap())
    }

    fn new_provider(host: &FontServiceHost) -> SharedFontProvider<FontServiceClient> {
        let (size, catalog) = host.service.clone_catalog().unwrap().shared_memory.unwrap();
        SharedFontProvider::new(Some(catalog), size, GENERATION, new_client(host))
    }

    fn query_for(code_point: u32) -> FallbackQuery {
        FallbackQuery {
            code_point,
            base_family: Utf16FlyString::default(),
            style: REGULAR,
            prefer_color_emoji: false,
        }
    }

    fn face_ids(server: &impl FontServer) -> [FaceId; 4] {
        CODE_POINTS.map(|code_point| server.match_font_for_code_point(&query_for(code_point)).face_id)
    }

    #[test]
    fn questions_from_several_threads_at_once_are_answered_one_at_a_time() {
        let host = new_host();
        let client = new_client(&host);
        let expected =
            CODE_POINTS.map(|code_point| host.service.match_font_for_code_point(query_for(code_point)).face_id);
        assert_eq!(
            expected.map(|face_id| face_id == FaceId(0)),
            [false, false, false, true]
        );
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| assert_eq!(face_ids(&client), expected));
            }
        });
    }

    // One host thread answers the connections of every process, and a process that goes away takes only its own
    // connection with it.
    #[test]
    fn one_host_answers_several_connections_and_outlives_a_closed_one() {
        let host = new_host();
        let first = new_client(&host);
        let second = new_client(&host);
        let expected = face_ids(&first);
        assert_eq!(face_ids(&second), expected);

        drop(first);
        assert_eq!(face_ids(&second), expected);
        assert_eq!(face_ids(&new_client(&host)), expected);
    }

    // A catalog face carries a face ID and no font data, and a match no more than a face ID, so the first use of a face
    // has to ask the font service to open it.
    #[test]
    fn a_provider_gets_its_fonts_on_the_connection() {
        let host = new_host();
        let provider = new_provider(&host);
        let name = Utf16FlyString::from_utf8;

        for code_point in CODE_POINTS {
            let typeface = provider.typeface_for_code_point(&query_for(code_point));
            assert_eq!(typeface.is_some(), code_point != 0x5D0);
        }

        let mut identifiers = Vec::new();
        provider.for_each_face(&name("Collection Test"), &mut |_, face| match face {
            FamilyFace::Listed(identifier) => identifiers.push(identifier),
            FamilyFace::Loaded(_) => panic!("the provider lists catalog faces"),
        });
        assert_eq!(identifiers.len(), 3);
        for identifier in identifiers {
            let typeface = provider.typeface_by_id(identifier).unwrap();
            assert_eq!(typeface.facts().family, name("Collection Test"));
        }

        assert!(provider.typeface_by_local_name(&name("lato bold")).is_some());
        assert!(provider.typeface_by_local_name(&name("missing")).is_none());
        assert!(provider.typeface(&name("Platform Alias"), REGULAR).is_some());
        assert!(provider.typeface(&name("Missing"), REGULAR).is_none());
        assert_eq!(provider.resolve_family(&name("sans-serif"), 400, 0), Some(name("Lato")));
        assert_eq!(provider.resolve_family(&name("cursive"), 400, 0), None);
    }
}
