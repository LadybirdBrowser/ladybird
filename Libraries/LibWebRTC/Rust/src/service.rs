/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! IPC dispatch loop for the WebRTCClient service.
//!
//! Host lookup replies reach their callers on the reader thread while the dispatch loop drives peer connections.

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Result, anyhow};
use libipc_rust::{Connection, Endpoint, Reply, ReplyTo};
use libwebrtcclient_rust::{webrtc_client_client, webrtc_client_server};
use rtc::ice::url::{ProtoType, SchemeType, Url};
use rtc::peer_connection::configuration::{
    RTCBundlePolicy, RTCConfigurationBuilder, RTCIceServer, RTCIceTransportPolicy, RTCOfferOptions,
};
use rtc::peer_connection::sdp::{RTCSdpType, RTCSessionDescription};
use rtc::peer_connection::transport::{RTCIceCandidateInit, RTCIceCandidateType};
use rtc::rtp_transceiver::rtp_sender::RtpCodecKind;
use rtc::rtp_transceiver::{RTCRtpTransceiverDirection, RTCRtpTransceiverInit};
use rtc::statistics::StatsSelector;
use rtc::statistics::report::{RTCStatsReport, RTCStatsReportEntry};
use rtc::statistics::stats::ice_candidate::RTCIceCandidateStats;
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot, watch};
use webrtc::data_channel::{DataChannel, DataChannelEvent, RTCDataChannelInit};
use webrtc::media_stream::track_remote::{TrackRemote, TrackRemoteEvent};
use webrtc::peer_connection::{
    PeerConnectionEventHandler, RTCConfiguration, RTCIceConnectionState, RTCIceGatheringState,
    RTCPeerConnectionIceErrorEvent, RTCPeerConnectionIceEvent, RTCPeerConnectionState, RTCSignalingState,
};
use webrtc::rtp_transceiver::{RtpSender, RtpTransceiver};

use crate::peer::{LocalNetwork, SharedPeerConnection, new_peer_connection};
use crate::video::VideoCodec;
use crate::video_sender::{NegotiatedVideoTrack, PacketizingTrack};

use crate::ipc::{
    ServerMessage as Message, TransceiverState, Transport, client as Client, received_audio, send, server as Server,
    to_optional_string, to_string,
};

type SharedWriter = Arc<Connection<webrtc_client_server::Endpoint, webrtc_client_client::Endpoint>>;

// A page controls everything below, so these bound what one renderer can make its helper hold.
const MAX_PEER_CONNECTIONS: usize = 256;
const MAX_TRANSCEIVERS: usize = 1024;
const MAX_SENDERS: usize = 1024;
const MAX_DATA_CHANNELS: usize = 1024;
const MAX_ICE_SERVER_URLS: usize = 32;
// Data a channel may have waiting to go out. A page that sends more than this is closed rather than buffered.
const MAX_DATA_CHANNEL_BUFFERED_AMOUNT: usize = 16 * 1024 * 1024;
// Messages waiting for the renderer to read them. Past this, incoming media is dropped and data channels are closed,
// so a peer can't grow the helper's memory while the renderer is stalled.
const MAX_PENDING_OUTGOING_MESSAGES: usize = 2048;
// A video frame is a whole encoded picture, and one that waits behind about a second of audio and video is too late to
// show, so video gives way well before the other messages do.
const MAX_PENDING_MESSAGES_FOR_VIDEO: usize = 64;
// Limit key frame requests to bound encoding and bandwidth costs.
const MIN_KEY_FRAME_REQUEST_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);
// Receivers whose key frame requests are being held back, past which further requests are dropped.
const MAX_RECENT_KEY_FRAME_REQUESTS: usize = 1024;
// Messages from the renderer waiting to be handled. Past this, the renderer's sends wait instead.
const INCOMING_QUEUE_CAPACITY: usize = 256;
// Requests waiting behind a connection's host lookups. Past this, they're dropped.
const MAX_DEFERRED_REQUESTS: usize = 4 * INCOMING_QUEUE_CAPACITY;
const HOST_LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Whether the browser lets this helper use the network at all. It doesn't when a proxy is configured, since none of
/// WebRTC's traffic could go through it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkAccess {
    Allowed,
    Denied,
}

/// A track of the renderer's that is being sent. The renderer encodes (and possibly encrypts, as Discord's DAVE
/// transform does) each frame, so the bytes it hands over go onto the wire as they are.
struct Sender {
    pc_id: u64,
    track: SenderTrack,
}

#[derive(Clone)]
enum SenderTrack {
    Audio(Arc<PacketizingTrack>),
    Video(Arc<NegotiatedVideoTrack>),
}

#[derive(Default)]
struct Registry {
    // Every id the renderer has created a connection under and not closed yet, including those still waiting for
    // their host lookups, which aren't in pcs yet.
    pc_ids: HashSet<u64>,
    pcs: HashMap<u64, SharedPeerConnection>,
    data_channels: HashMap<u64, Arc<dyn DataChannel>>,
    senders: HashMap<u64, Sender>,
    // The track that each video transceiver sends through, whether or not the renderer has given it anything to
    // send, with the connection it belongs to.
    video_tracks: HashMap<u64, (u64, Arc<NegotiatedVideoTrack>)>,
    audio_tracks: HashMap<u64, (u64, Arc<PacketizingTrack>)>,
    channel_owners: HashMap<u64, u64>,
    transceivers: HashMap<u64, (u64, Arc<dyn RtpTransceiver>)>,
    // Indexed by receiver ID for key frame requests.
    remote_tracks: HashMap<u64, Arc<RemoteTrack>>,
    // Suppress the synthetic ICE candidate for these connections.
    pcs_without_network: HashSet<u64>,
    // Keyed by connection ID and webrtc-rs transceiver ID.
    refusing_retransmission: HashSet<(u64, usize)>,
    // Keep the latest edited and original SDP per connection and offer/answer type.
    // webrtc-rs only accepts the original when setting the local description.
    edited_descriptions: HashMap<(u64, bool), (String, String)>,
    // Keyed by connection and receiver, and only kept while a request would still be held back.
    last_key_frame_requests: HashMap<(u64, u64), std::time::Instant>,
}

impl Registry {
    fn remove_data_channel(&mut self, channel_id: u64) -> Option<Arc<dyn DataChannel>> {
        self.channel_owners.remove(&channel_id);
        self.data_channels.remove(&channel_id)
    }
}

struct State {
    network_access: NetworkAccess,
    registry: AsyncMutex<Registry>,
    writer: SharedWriter,
    // Set by the renderer before it creates its first connection.
    received_audio_writer: OnceLock<Arc<Transport>>,
    next_remote_channel_id: AtomicU64,
    // Transceivers that a remote description made are given ids past the u32 range too, which the renderer then
    // knows them by.
    next_remote_transceiver_id: AtomicU64,
    // Last signaling state reported to the renderer for each connection.
    signaling_states: std::sync::Mutex<HashMap<u64, String>>,
}

impl State {
    fn new(writer: SharedWriter, network_access: NetworkAccess) -> Self {
        Self {
            network_access,
            registry: AsyncMutex::new(Registry::default()),
            writer,
            received_audio_writer: OnceLock::new(),
            // Remote-opened channel ids start past the u32 range so they don't collide with
            // host-allocated ids on either side. The host uses the lower range.
            next_remote_channel_id: AtomicU64::new(1u64 << 32),
            next_remote_transceiver_id: AtomicU64::new(1u64 << 32),
            signaling_states: std::sync::Mutex::new(HashMap::new()),
        }
    }

    fn report_signaling_state(&self, pc_id: u64, state: String) {
        {
            let mut states = self.signaling_states.lock().unwrap_or_else(|error| error.into_inner());
            if states.get(&pc_id) == Some(&state) {
                return;
            }
            states.insert(pc_id, state.clone());
        }
        let _ = self.writer.post(Client::OnSignalingState {
            pc_id,
            state: state.into(),
        });
    }

    fn renderer_is_behind(&self) -> bool {
        self.writer.pending_message_count() > MAX_PENDING_OUTGOING_MESSAGES
    }
}

/// A message from the renderer and where its reply goes.
struct Incoming {
    message: Message,
    reply_to: ReplyTo,
}

/// A request in the dispatch loop, or the creation of a connection whose request was already answered.
enum Deferred {
    Message(Incoming),
    Create(u64, PeerConfiguration),
}

async fn wait_for_disconnect(disconnected: &watch::Receiver<bool>) {
    let mut disconnected = disconnected.clone();
    let _ = disconnected.wait_for(|disconnected| *disconnected).await;
}

fn connect(transport: Transport) -> (SharedWriter, mpsc::Receiver<Incoming>, watch::Receiver<bool>) {
    let (wake, arrivals) = std::sync::mpsc::sync_channel(1);
    let (writer, mut reader) = Connection::new(transport, move |_| {
        let _ = wake.try_send(());
    });
    let (message_sender, messages) = mpsc::channel(INCOMING_QUEUE_CAPACITY);
    let (disconnect_sender, disconnected) = watch::channel(false);
    std::thread::spawn(move || {
        // A handler may be waiting for a host lookup. Dispatch replies here so they do not wait behind it.
        while let Ok(next) = reader.next_message_with_reply() {
            if let Some((message, reply_to)) = next {
                if message_sender.blocking_send(Incoming { message, reply_to }).is_err() {
                    break;
                }
            } else if arrivals.recv().is_err() {
                break;
            }
        }
        let _ = disconnect_sender.send(true);
    });
    (writer, messages, disconnected)
}

pub async fn run(transport: Transport, network_access: NetworkAccess) -> Result<()> {
    let (writer, mut messages, disconnected) = connect(transport);
    let state = Arc::new(State::new(writer, network_access));

    // A connection whose ICE servers need host lookups waits for the renderer to answer them, so the loop keeps
    // reading meanwhile: the renderer may be blocked on a synchronous request of its own, which would hold up those
    // answers. The other requests wait in line behind the connection, so that everything still happens in the order
    // the renderer asked for it.
    let mut pending_creation: Option<Pin<Box<dyn Future<Output = Result<()>> + Send + '_>>> = None;
    let mut deferred: VecDeque<Deferred> = VecDeque::new();

    // Nothing is left to answer once the renderer is gone, so a handler that's stuck must not keep the helper alive.
    loop {
        let next = match pending_creation.is_none().then(|| deferred.pop_front()).flatten() {
            Some(next) => next,
            None => tokio::select! {
                biased;
                () = wait_for_disconnect(&disconnected) => break,
                result = async { pending_creation.as_mut().expect("a creation is pending").await }, if pending_creation.is_some() => {
                    pending_creation = None;
                    if let Err(error) = result {
                        log::warn!("handler error: {error:?}");
                    }
                    continue;
                },
                message = messages.recv() => match message {
                    Some(message) => Deferred::Message(message),
                    None => break,
                },
            },
        };

        let next = match next {
            // The renderer waits for the answer, so only the creation itself can wait in line.
            Deferred::Message(Incoming {
                message: Message::CreatePeerConnection(req),
                reply_to,
            }) => match begin_peer_connection(&state, Reply::new(reply_to), req.pc_id, req.configuration).await {
                Some(configuration) => Deferred::Create(req.pc_id, configuration),
                None => continue,
            },
            Deferred::Message(Incoming {
                message: Message::SetConfiguration(req),
                reply_to,
            }) => {
                check_new_configuration(&state, Reply::new(reply_to), req.configuration);
                continue;
            }
            next => next,
        };

        let renderer_waits = matches!(
            next,
            Deferred::Message(Incoming {
                message: Message::InitTransport(_) | Message::GetSenderSsrc(_),
                ..
            })
        );
        if pending_creation.is_some() && !renderer_waits {
            if deferred.len() >= MAX_DEFERRED_REQUESTS {
                log::warn!("dropping a request: too many are waiting for a peer connection's host lookups");
                if let Deferred::Message(incoming) = next {
                    incoming.reply_to.abandon(webrtc_client_server::Endpoint::MAGIC);
                }
                continue;
            }
            deferred.push_back(next);
            continue;
        }

        let handled: Pin<Box<dyn Future<Output = Result<()>> + Send + '_>> = match next {
            Deferred::Create(pc_id, configuration) if needs_host_lookups(&configuration) => {
                pending_creation = Some(Box::pin(create_peer_connection(&state, pc_id, configuration)));
                continue;
            }
            Deferred::Create(pc_id, configuration) => Box::pin(create_peer_connection(&state, pc_id, configuration)),
            Deferred::Message(incoming) => Box::pin(dispatch(&state, incoming)),
        };
        tokio::select! {
            biased;
            () = wait_for_disconnect(&disconnected) => break,
            result = handled => if let Err(error) = result {
                log::warn!("handler error: {error:?}");
            },
        }
    }
    drop(pending_creation);

    let teardown = async {
        let peers = {
            let mut registry = state.registry.lock().await;
            registry.senders.clear();
            registry.video_tracks.clear();
            registry.audio_tracks.clear();
            registry.data_channels.clear();
            registry.channel_owners.clear();
            registry.transceivers.clear();
            registry.remote_tracks.clear();
            std::mem::take(&mut registry.pcs)
        };
        for (_, peer) in peers {
            let _ = peer.close().await;
        }
    };
    if tokio::time::timeout(TEARDOWN_TIMEOUT, teardown).await.is_err() {
        log::warn!("gave up closing peer connections");
    }
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
enum HostCandidates {
    Exposed,
    Obfuscated,
}

#[derive(serde::Deserialize)]
struct HostConfiguration {
    ice_servers: Vec<RTCIceServer>,
    ice_transport_policy: String,
    bundle_policy: String,
    ice_candidate_pool_size: u8,
    host_candidates: HostCandidates,
}

/// Build the RTC configuration after resolving the ICE server hostnames.
struct PeerConfiguration {
    ice_servers: Vec<RTCIceServer>,
    ice_transport_policy: RTCIceTransportPolicy,
    bundle_policy: RTCBundlePolicy,
    ice_candidate_pool_size: u8,
    local_network: LocalNetwork,
}

impl PeerConfiguration {
    fn build(&self, ice_servers: Vec<RTCIceServer>) -> RTCConfiguration {
        RTCConfigurationBuilder::new()
            .with_ice_servers(ice_servers)
            .with_ice_transport_policy(self.ice_transport_policy)
            .with_bundle_policy(self.bundle_policy)
            .with_ice_candidate_pool_size(self.ice_candidate_pool_size)
            .build()
    }
}

fn parse_configuration(json: &str, network_access: NetworkAccess) -> Result<PeerConfiguration> {
    let host: HostConfiguration = serde_json::from_str(json)?;
    let mut configuration = PeerConfiguration {
        ice_servers: validate_ice_servers(host.ice_servers)?,
        ice_transport_policy: match host.ice_transport_policy.as_str() {
            "relay" => RTCIceTransportPolicy::Relay,
            "all" => RTCIceTransportPolicy::All,
            _ => return Err(anyhow!("Invalid ICE transport policy")),
        },
        bundle_policy: match host.bundle_policy.as_str() {
            "balanced" => RTCBundlePolicy::Balanced,
            "max-compat" => RTCBundlePolicy::MaxCompat,
            "max-bundle" => RTCBundlePolicy::MaxBundle,
            _ => return Err(anyhow!("Invalid bundle policy")),
        },
        ice_candidate_pool_size: host.ice_candidate_pool_size,
        local_network: LocalNetwork::Exposed,
    };
    configuration.local_network = match (network_access, host.host_candidates) {
        (NetworkAccess::Denied, _) => {
            configuration.ice_servers.clear();
            LocalNetwork::Unavailable
        }
        (NetworkAccess::Allowed, HostCandidates::Exposed) => LocalNetwork::Exposed,
        (NetworkAccess::Allowed, HostCandidates::Obfuscated) => LocalNetwork::Obfuscated,
    };
    Ok(configuration)
}

/// Keeps the ICE servers this helper supports: STUN and TURN over UDP. Like Chromium, it refuses ports below 1024 other
/// than those of DNS, HTTP and HTTPS, so pages can't aim STUN and TURN traffic at local services.
fn validate_ice_servers(servers: Vec<RTCIceServer>) -> Result<Vec<RTCIceServer>> {
    if servers.iter().map(|server| server.urls.len()).sum::<usize>() > MAX_ICE_SERVER_URLS {
        return Err(anyhow!("Too many ICE server URLs"));
    }
    let mut validated = Vec::new();
    for mut server in servers {
        let mut urls = Vec::new();
        for raw in &server.urls {
            let url = Url::parse_url(raw).map_err(|error| anyhow!("Invalid ICE server URL '{raw}': {error}"))?;
            let reachable = match url.scheme {
                SchemeType::Stun => true,
                SchemeType::Turn => url.proto == ProtoType::Udp,
                _ => false,
            };
            if !reachable {
                log::warn!("ignoring ICE server '{raw}': only STUN and TURN over UDP are supported");
                continue;
            }
            if url.port < 1024 && !matches!(url.port, 53 | 80 | 443) {
                log::warn!("ignoring ICE server '{raw}' on a restricted port");
                continue;
            }
            urls.push(raw.clone());
        }
        if !urls.is_empty() {
            server.urls = urls;
            validated.push(server);
        }
    }
    Ok(validated)
}

/// Looks host names up through the renderer, which asks RequestServer, so that the browser's DNS settings apply. The
/// dispatch loop waits for the answers, so the lookups all run at once under one deadline.
async fn look_up_hosts(state: &State, hosts: HashSet<String>) -> HashMap<String, Vec<Ipv4Addr>> {
    let mut lookups = Vec::new();
    for host in hosts {
        let (sender, response) = oneshot::channel();
        if state
            .writer
            .call(
                Client::ResolveHost {
                    host: host.clone().into(),
                },
                move |response| {
                    if let Ok(response) = response {
                        let _ = sender.send(response.addresses);
                    }
                },
            )
            .is_ok()
        {
            lookups.push((host, response));
        }
    }

    let deadline = tokio::time::Instant::now() + HOST_LOOKUP_TIMEOUT;
    let mut addresses_by_host = HashMap::new();
    for (host, response) in lookups {
        let Ok(Ok(addresses)) = tokio::time::timeout_at(deadline, response).await else {
            log::warn!("looking up '{host}' failed");
            continue;
        };
        // ICE only gathers over IPv4.
        let addresses = addresses
            .into_iter()
            .map(to_string)
            .filter_map(|address| match address.parse::<IpAddr>() {
                Ok(IpAddr::V4(address)) => Some(address),
                _ => None,
            })
            .collect();
        addresses_by_host.insert(host, addresses);
    }
    addresses_by_host
}

/// Replaces the host names in ICE server URLs with their addresses, since webrtc-rs would look them up with the
/// system's resolver.
async fn resolve_ice_servers(state: &State, servers: Vec<RTCIceServer>) -> Vec<RTCIceServer> {
    let hosts = servers
        .iter()
        .flat_map(|server| &server.urls)
        .filter_map(|raw| Url::parse_url(raw).ok())
        .filter(|url| url.host.parse::<IpAddr>().is_err())
        .map(|url| url.host)
        .collect();
    let addresses_by_host = look_up_hosts(state, hosts).await;

    let mut resolved = Vec::new();
    for mut server in servers {
        let mut urls = Vec::new();
        for raw in &server.urls {
            let Ok(mut url) = Url::parse_url(raw) else {
                continue;
            };
            match url.host.parse::<IpAddr>() {
                Ok(IpAddr::V4(_)) => urls.push(raw.clone()),
                Ok(IpAddr::V6(_)) => log::warn!("ignoring ICE server '{raw}': ICE only gathers over IPv4"),
                Err(_) => {
                    for address in addresses_by_host.get(&url.host).into_iter().flatten() {
                        url.host = address.to_string();
                        urls.push(url.to_string());
                    }
                }
            }
        }
        if !urls.is_empty() {
            server.urls = urls;
            resolved.push(server);
        }
    }
    resolved
}

/// Whether a remote candidate names its host, which webrtc-rs would look up with the system's resolver. mDNS names
/// are fine, since they're resolved on the local network.
fn candidate_needs_name_resolution(candidate: &str) -> bool {
    let candidate = candidate.strip_prefix("a=").unwrap_or(candidate);
    let Some(address) = candidate.split_ascii_whitespace().nth(4) else {
        return false;
    };
    address.parse::<IpAddr>().is_err() && !address.to_ascii_lowercase().ends_with(".local")
}

fn should_ignore_remote_candidate(candidate: &str) -> bool {
    if candidate_needs_name_resolution(candidate) {
        return true;
    }
    let candidate = candidate.strip_prefix("a=").unwrap_or(candidate);
    let candidate = candidate.strip_prefix("candidate:").unwrap_or(candidate);
    if !candidate
        .split_ascii_whitespace()
        .nth(2)
        .is_some_and(|transport| transport.eq_ignore_ascii_case("ssltcp"))
    {
        return false;
    }

    // Legacy SSLTCP candidates have TCP syntax. Validate the fields without passing the address to the ICE agent.
    let mut fields: Vec<_> = candidate.split_ascii_whitespace().collect();
    fields[2] = "tcp";
    fields.get(6) == Some(&"typ") && rtc::ice::candidate::unmarshal_candidate(&fields.join(" ")).is_ok()
}

/// Omits remote candidates that the ICE agent cannot use.
fn remove_unusable_candidates(sdp: &str) -> String {
    let mut result = String::with_capacity(sdp.len());
    for line in sdp.split_inclusive('\n') {
        if line.starts_with("a=candidate:") && should_ignore_remote_candidate(line.trim_end()) {
            continue;
        }
        result.push_str(line);
    }
    result
}

/// https://www.rfc-editor.org/rfc/rfc3551#section-6
/// The encoding of a static payload type, which an SDP need not give in an rtpmap line (RFC 8866, section 5.14).
fn static_payload_type_encoding(payload_type: u8) -> Option<&'static str> {
    Some(match payload_type {
        0 => "PCMU/8000",
        3 => "GSM/8000",
        4 => "G723/8000",
        5 => "DVI4/8000",
        6 => "DVI4/16000",
        7 => "LPC/8000",
        8 => "PCMA/8000",
        9 => "G722/8000",
        10 => "L16/44100/2",
        11 => "L16/44100",
        12 => "QCELP/8000",
        13 => "CN/8000",
        14 => "MPA/90000",
        15 => "G728/8000",
        16 => "DVI4/11025",
        17 => "DVI4/22050",
        18 => "G729/8000",
        25 => "CelB/90000",
        26 => "JPEG/90000",
        28 => "nv/90000",
        31 => "H261/90000",
        32 => "MPV/90000",
        33 => "MP2T/90000",
        34 => "H263/90000",
        _ => return None,
    })
}

/// webrtc-rs requires an rtpmap line for every listed payload type, including static ones.
fn add_rtpmap_lines_for_static_payload_types(sdp: &str) -> String {
    let line_ending = if sdp.contains("\r\n") { "\r\n" } else { "\n" };
    let mut result = String::with_capacity(sdp.len());
    let mut section: Vec<&str> = Vec::new();

    let flush = |section: &mut Vec<&str>, result: &mut String| {
        for line in section.iter() {
            result.push_str(line);
        }
        let Some(media) = section.first().and_then(|line| line.trim_end().strip_prefix("m=")) else {
            section.clear();
            return;
        };
        // NB: webrtc-rs splits on any whitespace, so this does too.
        let fields: Vec<&str> = media.split_whitespace().collect();
        if fields.len() < 4 || !fields[2].contains("RTP") {
            section.clear();
            return;
        }
        let mapped: std::collections::HashSet<&str> = section
            .iter()
            .filter_map(|line| line.trim_end().strip_prefix("a=rtpmap:"))
            .filter_map(|rest| rest.split_whitespace().next())
            .collect();
        if !result.ends_with('\n') {
            result.push_str(line_ending);
        }
        for payload_type in &fields[3..] {
            if mapped.contains(payload_type) {
                continue;
            }
            if let Some(encoding) = payload_type.parse().ok().and_then(static_payload_type_encoding) {
                result.push_str(&format!("a=rtpmap:{payload_type} {encoding}{line_ending}"));
            }
        }
        section.clear();
    };

    for line in sdp.split_inclusive('\n') {
        if line.starts_with("m=") {
            flush(&mut section, &mut result);
        }
        section.push(line);
    }
    flush(&mut section, &mut result);
    result
}

/// Answers a request to create a peer connection, and returns what to create it with if it may be.
async fn begin_peer_connection(
    state: &State,
    reply: Reply<Server::CreatePeerConnectionResponse>,
    pc_id: u64,
    configuration: libipc_rust::wire::Utf8String,
) -> Option<PeerConfiguration> {
    let parsed = {
        let mut registry = state.registry.lock().await;
        // A connection replaced under its id would never be closed, and would keep its resources and its events.
        if registry.pc_ids.contains(&pc_id) {
            Err(anyhow!("Peer connection id {pc_id} is already in use"))
        } else if registry.pc_ids.len() >= MAX_PEER_CONNECTIONS {
            Err(anyhow!("Too many peer connections"))
        } else {
            let parsed = parse_configuration(&to_string(configuration), state.network_access);
            if parsed.is_ok() {
                registry.pc_ids.insert(pc_id);
            }
            parsed
        }
    };
    let error = match &parsed {
        Ok(_) => String::new(),
        Err(error) => error.to_string(),
    };
    // The renderer waits for this answer, so it has to come before the host lookups the renderer serves.
    reply.send(Server::CreatePeerConnectionResponse { error: error.into() });
    parsed.ok()
}

/// Checks a new configuration without applying it.
/// FIXME: Apply it as well, so that the next ICE gathering uses its servers.
fn check_new_configuration(
    state: &State,
    reply: Reply<Server::SetConfigurationResponse>,
    configuration: libipc_rust::wire::Utf8String,
) {
    let error = match parse_configuration(&to_string(configuration), state.network_access) {
        Ok(_) => String::new(),
        Err(error) => error.to_string(),
    };
    reply.send(Server::SetConfigurationResponse { error: error.into() });
}

fn needs_host_lookups(configuration: &PeerConfiguration) -> bool {
    configuration.ice_servers.iter().any(|server| {
        server
            .urls
            .iter()
            .any(|raw| Url::parse_url(raw).is_ok_and(|url| url.host.parse::<IpAddr>().is_err()))
    })
}

async fn create_peer_connection(state: &Arc<State>, pc_id: u64, configuration: PeerConfiguration) -> Result<()> {
    let ice_servers = resolve_ice_servers(state, configuration.ice_servers.clone()).await;
    // webrtc-rs rejects relay-only connections without TURN servers. Disable network access
    // so the connection still produces no usable candidates.
    let mut local_network = configuration.local_network;
    let mut configuration = configuration;
    if configuration.ice_transport_policy == RTCIceTransportPolicy::Relay
        && !ice_servers
            .iter()
            .flat_map(|server| &server.urls)
            .any(|url| url.starts_with("turn"))
    {
        configuration.ice_transport_policy = RTCIceTransportPolicy::All;
        local_network = LocalNetwork::Unavailable;
    }
    let handler = Arc::new(PeerEvents {
        pc_id,
        passes_on_candidates: local_network != LocalNetwork::Unavailable,
        hides_host_addresses: local_network == LocalNetwork::Obfuscated,
        state: Arc::downgrade(state),
        writer: state.writer.clone(),
    });
    if local_network == LocalNetwork::Unavailable {
        state.registry.lock().await.pcs_without_network.insert(pc_id);
    }
    let created = new_peer_connection(local_network, configuration.build(ice_servers), handler).await;
    let pc = match created {
        Ok(pc) => pc,
        Err(error) => {
            // The renderer has already been told the connection exists, so it learns of this as a failure.
            log::warn!("creating peer connection {pc_id} failed: {error:#}");
            state
                .writer
                .post(Client::OnIceConnectionState {
                    pc_id,
                    state: "failed".into(),
                })
                .map_err(|error| anyhow!("{error:?}"))?;
            state
                .writer
                .post(Client::OnConnectionState {
                    pc_id,
                    state: "failed".into(),
                })
                .map_err(|error| anyhow!("{error:?}"))?;
            return Ok(());
        }
    };
    let mut registry = state.registry.lock().await;
    // The renderer may have closed the connection while its host lookups ran.
    if !registry.pc_ids.contains(&pc_id) {
        drop(registry);
        let _ = pc.close().await;
        return Ok(());
    }
    registry.pcs.insert(pc_id, pc);
    Ok(())
}

async fn dispatch(state: &Arc<State>, Incoming { message, reply_to }: Incoming) -> Result<()> {
    match message {
        Message::InitTransport(req) => {
            log::info!("InitTransport: peer_pid={}", req.peer_pid);
            let response = Server::InitTransportResponse {
                peer_pid: std::process::id() as i32,
            };
            Reply::new(reply_to).send(response);
        }
        Message::SetReceivedAudioWriter(req) => {
            let writer = Arc::new(req.writer.into_transport()?);
            if state.received_audio_writer.set(writer).is_err() {
                log::warn!("the renderer already receives audio");
            }
        }
        Message::CreatePeerConnection(req) => {
            if let Some(configuration) =
                begin_peer_connection(state, Reply::new(reply_to), req.pc_id, req.configuration).await
            {
                create_peer_connection(state, req.pc_id, configuration).await?;
            }
        }
        Message::SetConfiguration(req) => check_new_configuration(state, Reply::new(reply_to), req.configuration),
        Message::ClosePeerConnection(req) => {
            let pc = {
                let mut registry = state.registry.lock().await;
                registry.senders.retain(|_, sender| sender.pc_id != req.pc_id);
                registry.video_tracks.retain(|_, (pc_id, _)| *pc_id != req.pc_id);
                registry.audio_tracks.retain(|_, (pc_id, _)| *pc_id != req.pc_id);
                registry.transceivers.retain(|_, (owner, _)| *owner != req.pc_id);
                registry.remote_tracks.retain(|_, remote| remote.pc_id != req.pc_id);
                let channels: Vec<_> = registry
                    .channel_owners
                    .iter()
                    .filter_map(|(id, owner)| (*owner == req.pc_id).then_some(*id))
                    .collect();
                for id in channels {
                    registry.channel_owners.remove(&id);
                    registry.data_channels.remove(&id);
                }
                registry.pc_ids.remove(&req.pc_id);
                registry.pcs_without_network.remove(&req.pc_id);
                registry
                    .refusing_retransmission
                    .retain(|(pc_id, _)| *pc_id != req.pc_id);
                registry.edited_descriptions.retain(|(pc_id, _), _| *pc_id != req.pc_id);
                state
                    .signaling_states
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(&req.pc_id);
                registry.pcs.remove(&req.pc_id)
            };
            if let Some(pc) = pc {
                let _ = pc.close().await;
            }
        }
        Message::GetSenderSsrc(req) => {
            let transceiver = state.registry.lock().await.transceivers.get(&req.sender_id).cloned();
            let ssrc = match transceiver {
                Some((_, transceiver)) => sender_ssrc(&*transceiver).await,
                None => 0,
            };
            Reply::new(reply_to).send(Server::GetSenderSsrcResponse { ssrc });
        }
        Message::GetStats(req) => {
            let reports = async {
                let pc = find_pc(state, req.pc_id)
                    .await
                    .ok_or_else(|| anyhow!("Unknown peer connection"))?;
                serialize_stats(pc.get_stats(std::time::Instant::now(), StatsSelector::None).await)
            }
            .await;
            // The renderer holds a promise for every request, so failures have to be answered too.
            let (reports, error) = match reports {
                Ok(reports) => (reports, String::new()),
                Err(error) => (String::new(), error.to_string()),
            };
            Reply::new(reply_to).send(Server::GetStatsResponse {
                reports: reports.into(),
                error: error.into(),
            });
        }
        Message::CreateOffer(req) => {
            let result = match find_pc(state, req.pc_id).await {
                Some(pc) => finish_created_description(state, req.pc_id, &pc, create_offer(&pc, req.ice_restart).await)
                    .await
                    .map_err(|error| error.to_string()),
                None => Err("unknown pc_id".to_owned()),
            };
            let (sdp_type, sdp, error) = match result {
                Ok(description) => (
                    format!("{:?}", description.sdp_type).to_lowercase(),
                    description.sdp,
                    None,
                ),
                Err(error) => (String::new(), String::new(), Some(error.into())),
            };
            Reply::new(reply_to).send(Server::CreateOfferResponse {
                sdp_type: sdp_type.into(),
                sdp: sdp.into(),
                error,
            });
        }
        Message::CreateAnswer(req) => {
            let result = match find_pc(state, req.pc_id).await {
                Some(pc) => finish_created_description(state, req.pc_id, &pc, pc.create_answer(None).await)
                    .await
                    .map_err(|error| error.to_string()),
                None => Err("unknown pc_id".to_owned()),
            };
            let (sdp_type, sdp, error) = match result {
                Ok(description) => (
                    format!("{:?}", description.sdp_type).to_lowercase(),
                    description.sdp,
                    None,
                ),
                Err(error) => (String::new(), String::new(), Some(error.into())),
            };
            Reply::new(reply_to).send(Server::CreateAnswerResponse {
                sdp_type: sdp_type.into(),
                sdp: sdp.into(),
                error,
            });
        }
        Message::SetLocalDescription(req) => {
            let sdp_type = to_string(req.sdp_type);
            let sdp = to_string(req.sdp);
            let error = if !req.is_modified {
                apply_description(state, req.pc_id, &sdp_type, sdp, true).await
            } else if parse_session_description(&sdp_type, sdp).is_none() {
                Some("could not parse SDP".to_string())
            } else {
                // A modified description has no effect beyond what the page reads back, so apply the one created last.
                apply_description(state, req.pc_id, &sdp_type, String::new(), true).await
            };
            Reply::new(reply_to).send(Server::SetLocalDescriptionResponse {
                error: error.map(Into::into),
                transceivers: transceiver_states(state, req.pc_id).await,
            });
        }
        Message::SetRemoteDescription(req) => {
            let error = apply_description(state, req.pc_id, &to_string(req.sdp_type), to_string(req.sdp), false).await;
            Reply::new(reply_to).send(Server::SetRemoteDescriptionResponse {
                error: error.map(Into::into),
                transceivers: transceiver_states(state, req.pc_id).await,
            });
        }
        Message::AddIceCandidate(req) => {
            let candidate = to_string(req.candidate);
            let error = if should_ignore_remote_candidate(&candidate) {
                None
            } else if let Some(pc) = find_pc(state, req.pc_id).await {
                let init = RTCIceCandidateInit {
                    candidate,
                    sdp_mid: to_optional_string(req.sdp_mid),
                    sdp_mline_index: req.sdp_mline_index.map(|v| v as u16),
                    username_fragment: to_optional_string(req.ufrag),
                    ..Default::default()
                };
                pc.add_ice_candidate(init)
                    .await
                    .err()
                    .map(|error| error.to_string().into())
            } else {
                Some("unknown pc_id".to_owned().into())
            };
            Reply::new(reply_to).send(Server::AddIceCandidateResponse { error });
        }
        Message::AddTransceiver(req) => {
            if state.registry.lock().await.transceivers.len() >= MAX_TRANSCEIVERS {
                return Err(anyhow!("Too many transceivers"));
            }
            if let Some(pc) = find_pc(state, req.pc_id).await {
                let kind = match to_string(req.kind).as_str() {
                    "audio" => RtpCodecKind::Audio,
                    "video" => RtpCodecKind::Video,
                    other => {
                        log::warn!("AddTransceiver: unknown kind {other}");
                        return Ok(());
                    }
                };
                let direction = match to_string(req.direction).as_str() {
                    "sendrecv" => RTCRtpTransceiverDirection::Sendrecv,
                    "sendonly" => RTCRtpTransceiverDirection::Sendonly,
                    "recvonly" => RTCRtpTransceiverDirection::Recvonly,
                    "inactive" => RTCRtpTransceiverDirection::Inactive,
                    other => {
                        log::warn!("AddTransceiver: unknown direction {other}");
                        RTCRtpTransceiverDirection::Sendrecv
                    }
                };
                // Without a track, webrtc-rs creates only a receiver. Start with a track even for inactive senders.
                // Specifying a codec here would force the answer to include it.
                let init = RTCRtpTransceiverInit {
                    direction: RTCRtpTransceiverDirection::Sendrecv,
                    ..Default::default()
                };
                let transceiver = if kind == RtpCodecKind::Video {
                    let track = new_video_track(state, req.pc_id, req.transceiver_id);
                    let transceiver = pc.add_transceiver_from_track(track.track(), Some(init)).await?;
                    state
                        .registry
                        .lock()
                        .await
                        .video_tracks
                        .insert(req.transceiver_id, (req.pc_id, track));
                    transceiver
                } else {
                    let track = new_audio_track(req.pc_id, req.transceiver_id);
                    let transceiver = pc.add_transceiver_from_track(track.track(), Some(init)).await?;
                    state
                        .registry
                        .lock()
                        .await
                        .audio_tracks
                        .insert(req.transceiver_id, (req.pc_id, track));
                    transceiver
                };
                transceiver.set_direction(direction).await?;
                state
                    .registry
                    .lock()
                    .await
                    .transceivers
                    .insert(req.transceiver_id, (req.pc_id, transceiver));
            }
        }
        Message::SetTransceiverDirection(req) => {
            let transceiver = state
                .registry
                .lock()
                .await
                .transceivers
                .get(&req.transceiver_id)
                .cloned();
            if let Some((owner, transceiver)) = transceiver
                && owner == req.pc_id
            {
                use RTCRtpTransceiverDirection as D;
                let direction = match to_string(req.direction).as_str() {
                    "sendrecv" => D::Sendrecv,
                    "sendonly" => D::Sendonly,
                    "recvonly" => D::Recvonly,
                    "inactive" => D::Inactive,
                    _ => return Err(anyhow!("Invalid transceiver direction")),
                };
                transceiver.set_direction(direction).await?;
            }
        }
        Message::SetCodecPreferences(req) => {
            let transceiver = state
                .registry
                .lock()
                .await
                .transceivers
                .get(&req.transceiver_id)
                .cloned();
            if let Some((owner, transceiver)) = transceiver
                && owner == req.pc_id
            {
                let kind = match (transceiver.sender().await?, transceiver.receiver().await?) {
                    (Some(sender), _) => sender.track().kind().await,
                    (None, Some(receiver)) => receiver.track().kind().await,
                    (None, None) => return Ok(()),
                };
                let available = crate::peer::codecs(kind);
                // Expand the page's single RFC 4588 preference into an RTX entry beside each preferred codec.
                let is_retransmission = |mime_type: &str| mime_type.to_ascii_lowercase().ends_with("/rtx");
                let retransmission_for = |payload_type: u8| {
                    let apt = format!("apt={payload_type}");
                    available.iter().find(|candidate| {
                        is_retransmission(&candidate.rtp_codec.mime_type)
                            && same_format_parameters(&candidate.rtp_codec.sdp_fmtp_line, &apt)
                    })
                };
                let codecs: Vec<_> = req
                    .codecs
                    .into_iter()
                    .map(|codec| {
                        (
                            to_string(codec.mime_type),
                            codec.clock_rate,
                            codec.channels.unwrap_or(0),
                            to_optional_string(codec.sdp_fmtp_line).unwrap_or_default(),
                        )
                    })
                    .collect();
                let with_retransmission = codecs.iter().any(|(mime_type, ..)| is_retransmission(mime_type));
                let mut preferred = Vec::new();
                for (mime_type, clock_rate, channels, sdp_fmtp_line) in &codecs {
                    if is_retransmission(mime_type) {
                        continue;
                    }
                    let found = available.iter().find(|candidate| {
                        let capability = &candidate.rtp_codec;
                        capability.mime_type.eq_ignore_ascii_case(mime_type)
                            && capability.clock_rate == *clock_rate
                            && capability.channels == *channels
                            && same_format_parameters(&capability.sdp_fmtp_line, sdp_fmtp_line)
                    });
                    let Some(found) = found else {
                        log::warn!("SetCodecPreferences: nothing offers {mime_type} {sdp_fmtp_line}");
                        continue;
                    };
                    if preferred.contains(found) {
                        continue;
                    }
                    preferred.push(found.clone());
                    if with_retransmission && let Some(retransmission) = retransmission_for(found.payload_type) {
                        preferred.push(retransmission.clone());
                    }
                }
                // webrtc-rs offers retransmission even when codec preferences exclude it. Filter it out of the SDP.
                let refuses_retransmission = !preferred.is_empty() && !with_retransmission;
                transceiver.set_codec_preferences(preferred).await?;
                let key = (req.pc_id, transceiver.id());
                let mut registry = state.registry.lock().await;
                if refuses_retransmission {
                    registry.refusing_retransmission.insert(key);
                } else {
                    registry.refusing_retransmission.remove(&key);
                }
            }
        }
        Message::StopTransceiver(req) => {
            let transceiver = state
                .registry
                .lock()
                .await
                .transceivers
                .get(&req.transceiver_id)
                .cloned();
            if let Some((owner, transceiver)) = transceiver
                && owner == req.pc_id
            {
                transceiver.stop().await?;
            }
        }
        Message::RequestKeyFrame(req) => {
            // FIXME: A receiver's id is its track's SSRC for now.
            let Ok(media_ssrc) = u32::try_from(req.receiver_id) else {
                return Ok(());
            };
            let remote = {
                let mut registry = state.registry.lock().await;
                let now = std::time::Instant::now();
                registry
                    .last_key_frame_requests
                    .retain(|_, last| now.duration_since(*last) < MIN_KEY_FRAME_REQUEST_INTERVAL);
                if registry.last_key_frame_requests.len() >= MAX_RECENT_KEY_FRAME_REQUESTS
                    || registry
                        .last_key_frame_requests
                        .contains_key(&(req.pc_id, req.receiver_id))
                {
                    return Ok(());
                }
                let remote = registry
                    .remote_tracks
                    .get(&req.receiver_id)
                    .filter(|remote| remote.pc_id == req.pc_id)
                    .cloned();
                if remote.is_some() {
                    registry
                        .last_key_frame_requests
                        .insert((req.pc_id, req.receiver_id), now);
                }
                remote
            };
            if let Some(remote) = remote {
                send_picture_loss_indication(&*remote.track, media_ssrc).await;
            }
        }
        Message::AddAudioTrack(req) => {
            if let Some(ssrc) = add_audio_track(state, req.pc_id, req.sender_id).await? {
                state
                    .writer
                    .post(Client::OnAudioTrackAdded {
                        pc_id: req.pc_id,
                        sender_id: req.sender_id,
                        ssrc,
                    })
                    .map_err(|error| anyhow!("{error:?}"))?;
            }
        }
        Message::AddVideoTrack(req) => {
            let codecs = req
                .codecs
                .into_iter()
                .filter_map(|codec| VideoCodec::from_name(&to_string(codec)))
                .collect();
            if let Some(ssrc) = add_video_track(state, req.pc_id, req.sender_id, codecs).await? {
                state
                    .writer
                    .post(Client::OnVideoTrackAdded {
                        pc_id: req.pc_id,
                        sender_id: req.sender_id,
                        ssrc,
                    })
                    .map_err(|error| anyhow!("{error:?}"))?;
            }
        }
        Message::AudioTrackEncodedFrame(req) => {
            write_encoded_frame(state, req.sender_id, req.duration_micros, req.payload).await;
        }
        Message::VideoTrackEncodedFrame(req) => {
            write_encoded_frame(state, req.sender_id, req.duration_micros, req.payload).await;
        }
        Message::RemoveTrack(req) => {
            // Keep the underlying track because webrtc-rs cannot bind another after removal.
            state.registry.lock().await.senders.remove(&req.sender_id);
            log::info!("RemoveTrack pc_id={} sender_id={}", req.pc_id, req.sender_id);
        }
        Message::AddDataChannel(req) => {
            if state.registry.lock().await.data_channels.len() >= MAX_DATA_CHANNELS {
                state
                    .writer
                    .post(Client::OnDataChannelError {
                        channel_id: req.channel_id,
                        error: "Too many data channels".to_owned().into(),
                    })
                    .map_err(|error| anyhow!("{error:?}"))?;
                state
                    .writer
                    .post(Client::OnDataChannelClosed {
                        channel_id: req.channel_id,
                    })
                    .map_err(|error| anyhow!("{error:?}"))?;
                return Ok(());
            }
            if let Some(pc) = find_pc(state, req.pc_id).await {
                let init = RTCDataChannelInit {
                    ordered: req.ordered,
                    max_packet_life_time: req.max_packet_life_time,
                    max_retransmits: req.max_retransmits,
                    protocol: to_string(req.protocol),
                    // webrtc-rs encodes negotiated-ness via a Some(channel_id); host already
                    // enforced that `negotiated == true` requires `id` to be set.
                    negotiated: if req.negotiated { req.id } else { None },
                };
                match pc.create_data_channel(&to_string(req.label), Some(init)).await {
                    Ok(dc) => {
                        wire_data_channel_events(state, req.channel_id, &dc);
                        {
                            let mut registry = state.registry.lock().await;
                            registry.channel_owners.insert(req.channel_id, req.pc_id);
                            registry.data_channels.insert(req.channel_id, dc);
                        }
                    }
                    Err(e) => log::warn!("create_data_channel: {e}"),
                }
            }
        }
        Message::DataChannelSendText(req) => {
            let data = to_string(req.data);
            if let Some(dc) = find_data_channel_with_room_for(state, req.channel_id, data.len()).await
                && let Err(e) = dc.send_text(&data).await
            {
                log::warn!("data_channel_send_text: {e}");
            }
        }
        Message::DataChannelSendBinary(req) => {
            if let Some(dc) = find_data_channel_with_room_for(state, req.channel_id, req.data.len()).await
                && let Err(e) = dc.send(bytes::BytesMut::from(&req.data[..])).await
            {
                log::warn!("data_channel_send_binary: {e}");
            }
        }
        Message::DataChannelClose(req) => {
            let removed = state.registry.lock().await.remove_data_channel(req.channel_id);
            if let Some(dc) = removed
                && let Err(e) = dc.close().await
            {
                log::warn!("data_channel_close: {e}");
            }
        }
        _ => log::warn!("refusing a response sent to the WebRTCClient service"),
    }
    Ok(())
}

fn serialize_stats(report: RTCStatsReport) -> Result<String> {
    serialize_stats_entries(report.iter())
}

fn serialize_stats_entries<'a>(report: impl Iterator<Item = &'a RTCStatsReportEntry>) -> Result<String> {
    let mut entries = serde_json::Map::new();
    for stats in report {
        let entry = match stats {
            RTCStatsReportEntry::LocalCandidate(candidate) => serialize_candidate_stats(candidate, true)?,
            RTCStatsReportEntry::RemoteCandidate(candidate) => {
                let address_is_signaled = candidate.candidate_type != RTCIceCandidateType::Prflx;
                serialize_candidate_stats(candidate, address_is_signaled)?
            }
            RTCStatsReportEntry::PeerConnection(stats) => serde_json::to_value(stats)?,
            RTCStatsReportEntry::Transport(stats) => serde_json::to_value(stats)?,
            RTCStatsReportEntry::IceCandidatePair(stats) => serde_json::to_value(stats)?,
            RTCStatsReportEntry::Certificate(stats) => serde_json::to_value(stats)?,
            RTCStatsReportEntry::Codec(stats) => serde_json::to_value(stats)?,
            RTCStatsReportEntry::DataChannel(stats) => serde_json::to_value(stats)?,
            RTCStatsReportEntry::InboundRtp(stats) => serde_json::to_value(stats)?,
            RTCStatsReportEntry::OutboundRtp(stats) => serde_json::to_value(stats)?,
            RTCStatsReportEntry::RemoteInboundRtp(stats) => serde_json::to_value(stats)?,
            RTCStatsReportEntry::RemoteOutboundRtp(stats) => serde_json::to_value(stats)?,
            RTCStatsReportEntry::AudioSource(stats) => serde_json::to_value(stats)?,
            RTCStatsReportEntry::VideoSource(stats) => serde_json::to_value(stats)?,
            RTCStatsReportEntry::AudioPlayout(stats) => serde_json::to_value(stats)?,
            _ => continue,
        };
        entries.insert(stats.id().to_owned(), entry);
    }
    // webrtc-rs lists peer-reflexive candidates learned from connectivity checks only in candidate pairs.
    // Include the missing remote candidates without exposing their addresses.
    let mut learned = Vec::new();
    for pair in entries.values() {
        if pair["type"] != "candidate-pair" {
            continue;
        }
        let Some(id) = pair["remoteCandidateId"].as_str() else {
            continue;
        };
        if !id.is_empty() && !entries.contains_key(id) {
            learned.push((
                id.to_owned(),
                serde_json::json!({
                    "id": id,
                    "type": "remote-candidate",
                    "timestamp": pair["timestamp"],
                    "transportId": pair["transportId"],
                    "candidateType": "prflx",
                    "address": null,
                    "protocol": "udp",
                }),
            ));
        }
    }
    entries.extend(learned);
    Ok(serde_json::to_string(&entries)?)
}

/// A peer-reflexive remote candidate's address is where the peer's connectivity checks came from, which the page may
/// never have seen. The peer may have hidden it behind an mDNS name, or the page may not have its candidates yet.
fn serialize_candidate_stats(candidate: &RTCIceCandidateStats, expose_address: bool) -> Result<serde_json::Value> {
    let mut entry = serde_json::to_value(candidate)?;
    if !expose_address && let Some(members) = entry.as_object_mut() {
        members.insert("address".to_owned(), serde_json::Value::Null);
    }
    Ok(entry)
}

/// Returns the first encoding's SSRC, or 0 if unavailable.
async fn sender_ssrc(transceiver: &dyn RtpTransceiver) -> u32 {
    let Ok(Some(sender)) = transceiver.sender().await else {
        return 0;
    };
    let Ok(parameters) = sender.get_parameters().await else {
        return 0;
    };
    parameters
        .encodings
        .first()
        .and_then(|encoding| encoding.rtp_coding_parameters.ssrc)
        .unwrap_or(0)
}

/// Gives a peer connection a track for the renderer to write encoded audio to, on the transceiver that the renderer
/// knows the sender by if there is one already, and returns the SSRC the track is sent under. Returns nothing if the
/// sender already has its track, or the connection is gone.
async fn add_audio_track(state: &Arc<State>, pc_id: u64, sender_id: u64) -> Result<Option<u32>> {
    if !has_room_for_sender(state, sender_id).await? {
        return Ok(None);
    }
    let Some(pc) = find_pc(state, pc_id).await else {
        return Ok(None);
    };
    let existing = {
        let registry = state.registry.lock().await;
        match (
            registry.audio_tracks.get(&sender_id),
            registry.transceivers.get(&sender_id),
        ) {
            (Some((owner, _)), _) | (_, Some((owner, _))) if *owner != pc_id => {
                return Err(anyhow!("Sender belongs to another peer"));
            }
            (Some((_, track)), Some((_, transceiver))) => Some((track.clone(), transceiver.clone())),
            _ => None,
        }
    };
    let (track, rtp_sender) = if let Some((track, transceiver)) = existing {
        let Some(sender) = transceiver.sender().await? else {
            return Ok(None);
        };
        (track, sender)
    } else {
        let track = new_audio_track(pc_id, sender_id);
        let rtp_sender = match pc.add_track(track.track()).await {
            Ok(rtp_sender) => rtp_sender,
            Err(error) => {
                log::warn!("pc.add_track: {error}");
                return Ok(None);
            }
        };
        remember_transceiver_of(state, &pc, pc_id, sender_id, &rtp_sender).await;
        state
            .registry
            .lock()
            .await
            .audio_tracks
            .insert(sender_id, (pc_id, track.clone()));
        (track, rtp_sender)
    };
    let ssrc = track.ssrc();
    follow_audio_negotiation(&track, &rtp_sender).await;
    state.registry.lock().await.senders.insert(
        sender_id,
        Sender {
            pc_id,
            track: SenderTrack::Audio(track),
        },
    );
    log::info!("add_audio_track pc_id={pc_id} sender_id={sender_id} ssrc={ssrc}");
    Ok(Some(ssrc))
}

fn new_audio_track(pc_id: u64, sender_id: u64) -> Arc<PacketizingTrack> {
    Arc::new(PacketizingTrack::new(
        RtpCodecKind::Audio,
        &format!("audio-{sender_id}"),
        &format!("ladybird-stream-{pc_id}"),
    ))
}

/// Use Opus once negotiated because that is what the renderer encodes.
async fn follow_audio_negotiation(track: &PacketizingTrack, sender: &Arc<dyn RtpSender>) {
    let Ok(parameters) = sender.get_parameters().await else {
        return;
    };
    let opus = parameters
        .rtp_parameters
        .codecs
        .iter()
        .find(|codec| codec.rtp_codec.mime_type.eq_ignore_ascii_case("audio/opus"));
    if let Some(opus) = opus
        && let Err(error) = track.use_codec(Some(opus)).await
    {
        log::warn!("sending audio in {} failed: {error}", opus.rtp_codec.mime_type);
    }
}

/// The same for video. The sender's transceiver has had the track since it was created, if the renderer created it.
async fn add_video_track(
    state: &Arc<State>,
    pc_id: u64,
    sender_id: u64,
    sendable_codecs: Vec<VideoCodec>,
) -> Result<Option<u32>> {
    if !has_room_for_sender(state, sender_id).await? {
        return Ok(None);
    }
    let Some(pc) = find_pc(state, pc_id).await else {
        return Ok(None);
    };
    let existing = {
        let registry = state.registry.lock().await;
        match (
            registry.video_tracks.get(&sender_id),
            registry.transceivers.get(&sender_id),
        ) {
            (Some((owner, _)), _) | (_, Some((owner, _))) if *owner != pc_id => {
                return Err(anyhow!("Sender belongs to another peer"));
            }
            (Some((_, track)), Some((_, transceiver))) => Some((track.clone(), transceiver.clone())),
            _ => None,
        }
    };
    let (track, rtp_sender) = if let Some((track, transceiver)) = existing {
        track.set_sendable_codecs(sendable_codecs);
        let Some(sender) = transceiver.sender().await? else {
            return Ok(None);
        };
        (track, sender)
    } else {
        // A video sender's track and transceiver are kept after the sender is removed, so they are bounded by
        // themselves rather than by the senders that are left.
        {
            let registry = state.registry.lock().await;
            if registry.transceivers.len() >= MAX_TRANSCEIVERS || registry.video_tracks.len() >= MAX_TRANSCEIVERS {
                return Err(anyhow!("Too many transceivers"));
            }
        }
        let track = new_video_track(state, pc_id, sender_id);
        track.set_sendable_codecs(sendable_codecs);
        let rtp_sender = match pc.add_track(track.track()).await {
            Ok(rtp_sender) => rtp_sender,
            Err(error) => {
                log::warn!("pc.add_track: {error}");
                return Ok(None);
            }
        };
        remember_transceiver_of(state, &pc, pc_id, sender_id, &rtp_sender).await;
        state
            .registry
            .lock()
            .await
            .video_tracks
            .insert(sender_id, (pc_id, track.clone()));
        (track, rtp_sender)
    };
    let ssrc = track.ssrc();
    // The session may already be negotiated when the renderer reports which codecs it can encode.
    if let Err(error) = track.follow_negotiation(&rtp_sender).await {
        log::warn!("binding a video sender to the session's codec failed: {error}");
    }
    state.registry.lock().await.senders.insert(
        sender_id,
        Sender {
            pc_id,
            track: SenderTrack::Video(track),
        },
    );
    log::info!("add_video_track pc_id={pc_id} sender_id={sender_id} ssrc={ssrc}");
    Ok(Some(ssrc))
}

async fn has_room_for_sender(state: &Arc<State>, sender_id: u64) -> Result<bool> {
    let registry = state.registry.lock().await;
    if registry.senders.contains_key(&sender_id) {
        return Ok(false);
    }
    if registry.senders.len() >= MAX_SENDERS {
        return Err(anyhow!("Too many senders"));
    }
    Ok(true)
}

/// Notifies the renderer of codec changes and key frame requests.
fn new_video_track(state: &Arc<State>, pc_id: u64, sender_id: u64) -> Arc<NegotiatedVideoTrack> {
    let writer = state.writer.clone();
    let key_frame_writer = state.writer.clone();
    let last_request = std::sync::Mutex::new(None::<std::time::Instant>);
    Arc::new(NegotiatedVideoTrack::new(
        format!("video-{sender_id}"),
        format!("ladybird-stream-{pc_id}"),
        Box::new(move |codec| {
            log::info!("pc_id={pc_id} sender_id={sender_id}: sending {codec:?}");
            let (codec, payload_type) = codec.map_or(("", 0), |(codec, payload_type)| (codec.name(), payload_type));
            let _ = writer.post(Client::OnVideoSenderCodec {
                pc_id,
                sender_id,
                codec: codec.into(),
                payload_type,
            });
        }),
        Arc::new(move || {
            let now = std::time::Instant::now();
            let mut last_request = last_request.lock().unwrap_or_else(|error| error.into_inner());
            if last_request.is_some_and(|last| now.duration_since(last) < MIN_KEY_FRAME_REQUEST_INTERVAL) {
                return;
            }
            *last_request = Some(now);
            let _ = key_frame_writer.post(Client::OnKeyFrameRequested { pc_id, sender_id });
        }),
    ))
}

/// Records the sender's transceiver under the sender ID known to the renderer.
async fn remember_transceiver_of(
    state: &Arc<State>,
    pc: &SharedPeerConnection,
    pc_id: u64,
    sender_id: u64,
    rtp_sender: &Arc<dyn RtpSender>,
) {
    for transceiver in pc.get_transceivers().await {
        if matches!(transceiver.sender().await, Ok(Some(sender)) if sender.id() == rtp_sender.id()) {
            state
                .registry
                .lock()
                .await
                .transceivers
                .insert(sender_id, (pc_id, transceiver));
            break;
        }
    }
}

/// Update both audio and video tracks after negotiation.
async fn rebind_video_tracks(state: &Arc<State>, pc_id: u64) {
    let tracks: Vec<_> = {
        let registry = state.registry.lock().await;
        registry
            .video_tracks
            .iter()
            .filter(|(_, (owner, _))| *owner == pc_id)
            .filter_map(|(id, (_, track))| Some((registry.transceivers.get(id)?.1.clone(), track.clone())))
            .collect()
    };
    for (transceiver, track) in tracks {
        if let Ok(Some(sender)) = transceiver.sender().await
            && let Err(error) = track.follow_negotiation(&sender).await
        {
            log::warn!("binding a video sender to the session's codec failed: {error}");
        }
    }
    let tracks: Vec<_> = {
        let registry = state.registry.lock().await;
        registry
            .audio_tracks
            .iter()
            .filter(|(_, (owner, _))| *owner == pc_id)
            .filter_map(|(id, (_, track))| Some((registry.transceivers.get(id)?.1.clone(), track.clone())))
            .collect()
    };
    for (transceiver, track) in tracks {
        if let Ok(Some(sender)) = transceiver.sender().await {
            follow_audio_negotiation(&track, &sender).await;
        }
    }
}

async fn write_encoded_frame(state: &Arc<State>, sender_id: u64, duration_micros: u32, payload: Vec<u8>) {
    use rtc::media::Sample;
    let track = state
        .registry
        .lock()
        .await
        .senders
        .get(&sender_id)
        .map(|sender| sender.track.clone());
    let Some(track) = track else {
        log::debug!("encoded frame for sender_id={sender_id}, which has no track");
        return;
    };
    let sample = Sample {
        data: payload.into(),
        duration: Duration::from_micros(u64::from(duration_micros)),
        ..Sample::new(std::time::Instant::now())
    };
    let result = match track {
        SenderTrack::Audio(track) => track.write_sample(&sample).await,
        SenderTrack::Video(track) => track.write_sample(&sample).await,
    };
    if let Err(error) = result {
        log::debug!("write_sample failed for sender_id={sender_id}: {error}");
    }
}

/// Compare format parameters ("a=1;b=2") regardless of order.
fn same_format_parameters(first: &str, second: &str) -> bool {
    fn parameters(line: &str) -> Vec<String> {
        let mut parameters: Vec<String> = line
            .split(';')
            .map(|parameter| parameter.trim().to_ascii_lowercase())
            .filter(|parameter| !parameter.is_empty())
            .collect();
        parameters.sort();
        parameters
    }
    parameters(first) == parameters(second)
}

async fn create_offer(pc: &SharedPeerConnection, ice_restart: bool) -> webrtc::error::Result<RTCSessionDescription> {
    pc.create_offer(Some(RTCOfferOptions { ice_restart })).await
}

async fn find_pc(state: &Arc<State>, pc_id: u64) -> Option<SharedPeerConnection> {
    state.registry.lock().await.pcs.get(&pc_id).cloned()
}

async fn find_data_channel(state: &Arc<State>, channel_id: u64) -> Option<Arc<dyn DataChannel>> {
    state.registry.lock().await.data_channels.get(&channel_id).cloned()
}

/// Finds a channel that can take `length` more bytes. One that can't is closed, since the page is sending faster than
/// the peer accepts and its data would otherwise pile up here.
async fn find_data_channel_with_room_for(
    state: &Arc<State>,
    channel_id: u64,
    length: usize,
) -> Option<Arc<dyn DataChannel>> {
    let dc = find_data_channel(state, channel_id).await?;
    if dc.outstanding_bytes().await.unwrap_or(0) + length <= MAX_DATA_CHANNEL_BUFFERED_AMOUNT {
        return Some(dc);
    }
    fail_data_channel(state, channel_id, &dc, "Too much data is waiting to be sent").await;
    None
}

async fn fail_data_channel(state: &State, channel_id: u64, dc: &Arc<dyn DataChannel>, error: &str) {
    log::warn!("closing data channel {channel_id}: {error}");
    let _ = state.writer.post(Client::OnDataChannelError {
        channel_id,
        error: error.to_owned().into(),
    });
    state.registry.lock().await.remove_data_channel(channel_id);
    let _ = dc.close().await;
}

fn wire_data_channel_events(state: &Arc<State>, channel_id: u64, dc: &Arc<dyn DataChannel>) {
    let writer = state.writer.clone();
    let weak_state = Arc::downgrade(state);
    let dc = dc.clone();
    tokio::spawn(async move {
        while let Some(event) = dc.poll().await {
            match event {
                DataChannelEvent::OnOpen => {
                    let _ = writer.post(Client::OnDataChannelOpen { channel_id });
                }
                DataChannelEvent::OnError => {
                    let _ = writer.post(Client::OnDataChannelError {
                        channel_id,
                        error: "The data channel failed".to_owned().into(),
                    });
                }
                DataChannelEvent::OnClose => break,
                DataChannelEvent::OnBufferedAmountLow => {
                    let _ = writer.post(Client::OnDataChannelBufferedAmountLow { channel_id });
                }
                DataChannelEvent::OnMessage(message) => {
                    if let Some(state) = weak_state.upgrade()
                        && state.renderer_is_behind()
                    {
                        // Close the channel on overload because we cannot silently drop messages.
                        fail_data_channel(
                            &state,
                            channel_id,
                            &dc,
                            "The page isn't keeping up with incoming messages",
                        )
                        .await;
                        break;
                    }
                    let _ = if message.is_string {
                        writer.post(Client::OnDataChannelMessageText {
                            channel_id,
                            data: String::from_utf8_lossy(&message.data).into_owned().into(),
                        })
                    } else {
                        writer.post(Client::OnDataChannelMessageBinary {
                            channel_id,
                            data: message.data.to_vec(),
                        })
                    };
                }
                _ => {}
            }
        }
        if let Some(state) = weak_state.upgrade() {
            state.registry.lock().await.remove_data_channel(channel_id);
        }
        let _ = writer.post(Client::OnDataChannelClosed { channel_id });
    });
}

async fn apply_description(
    state: &Arc<State>,
    pc_id: u64,
    sdp_type: &str,
    sdp: String,
    is_local: bool,
) -> Option<String> {
    let Some(pc) = find_pc(state, pc_id).await else {
        return Some("unknown pc_id".to_string());
    };
    // Discord's SDP marks every m= section as `a=inactive`, and webrtc-rs's
    // extract_ice_details skips inactive sections wholesale, so the SDP-embedded
    // candidates never make it into the ICE agent. Pull them out ourselves and
    // trickle them in after set_remote_description.
    let sdp = if is_local {
        sdp
    } else {
        add_rtpmap_lines_for_static_payload_types(&remove_unusable_candidates(&sdp))
    };
    let extracted_candidates = if !is_local {
        extract_candidate_lines(&sdp)
    } else {
        Vec::new()
    };

    log_sdp_summary(pc_id, if is_local { "local" } else { sdp_type }, &sdp);
    let mut parsed = parse_session_description(sdp_type, sdp);
    if is_local && let Some(description) = parsed.as_mut() {
        let registry = state.registry.lock().await;
        if let Some((edited, original)) = registry
            .edited_descriptions
            .get(&(pc_id, description.sdp_type == RTCSdpType::Offer))
            && *edited == description.sdp
        {
            description.sdp = original.clone();
        }
    }
    let Some(desc) = parsed else {
        return Some("could not parse SDP".to_string());
    };
    describe_sent_codecs(state, pc_id, &desc.sdp).await;
    let result = if is_local {
        pc.set_local_description(desc).await
    } else {
        pc.set_remote_description(desc).await
    };
    match result {
        Ok(()) => {
            for candidate in extracted_candidates {
                match pc.add_ice_candidate(candidate).await {
                    Ok(()) => {}
                    Err(e) => log::warn!("trickle ICE candidate from SDP failed: {e}"),
                }
            }
            rebind_video_tracks(state, pc_id).await;
            // The renderer needs the new state before webrtc-rs delivers its callback.
            state.report_signaling_state(pc_id, signaling_state_of(&pc).await.to_owned());
            None
        }
        Err(e) => Some(e.to_string()),
    }
}

/// Remove synthetic ICE candidates and strip retransmission from media sections that exclude it.
async fn finish_created_description(
    state: &Arc<State>,
    pc_id: u64,
    pc: &SharedPeerConnection,
    created: webrtc::error::Result<RTCSessionDescription>,
) -> webrtc::error::Result<RTCSessionDescription> {
    let mut description = created?;
    let (without_network, refusing) = {
        let registry = state.registry.lock().await;
        let refusing: Vec<usize> = registry
            .refusing_retransmission
            .iter()
            .filter_map(|(owner, id)| (*owner == pc_id).then_some(*id))
            .collect();
        (registry.pcs_without_network.contains(&pc_id), refusing)
    };
    let mut mids_without_retransmission = HashSet::new();
    if !refusing.is_empty() {
        for transceiver in pc.get_transceivers().await {
            if refusing.contains(&transceiver.id())
                && let Ok(Some(mid)) = transceiver.mid().await
            {
                mids_without_retransmission.insert(mid);
            }
        }
    }
    let key = (pc_id, description.sdp_type == RTCSdpType::Offer);
    if without_network || !mids_without_retransmission.is_empty() {
        let edited = edit_created_sdp(&description.sdp, without_network, &mids_without_retransmission);
        let original = std::mem::replace(&mut description.sdp, edited.clone());
        state
            .registry
            .lock()
            .await
            .edited_descriptions
            .insert(key, (edited, original));
    } else {
        state.registry.lock().await.edited_descriptions.remove(&key);
    }
    Ok(description)
}

fn edit_created_sdp(sdp: &str, without_candidates: bool, mids_without_retransmission: &HashSet<String>) -> String {
    // The first section holds the session-level lines.
    let mut sections: Vec<Vec<&str>> = vec![Vec::new()];
    for line in sdp.split_inclusive('\n') {
        if line.starts_with("m=") {
            sections.push(Vec::new());
        }
        sections.last_mut().unwrap().push(line);
    }
    let mut result = String::with_capacity(sdp.len());
    for section in sections {
        let lines = |line: &&str| line.trim_end().to_owned();
        let mid = section
            .iter()
            .find_map(|line| line.trim_end().strip_prefix("a=mid:").map(str::to_owned));
        let mut payload_types: HashSet<String> = HashSet::new();
        let mut ssrcs: HashSet<String> = HashSet::new();
        if mid.is_some_and(|mid| mids_without_retransmission.contains(&mid)) {
            for line in section.iter().map(lines) {
                if let Some(rest) = line.strip_prefix("a=rtpmap:")
                    && let Some((payload_type, encoding)) = rest.split_once(' ')
                    && encoding.to_ascii_lowercase().starts_with("rtx/")
                {
                    payload_types.insert(payload_type.to_owned());
                }
                if let Some(group) = line.strip_prefix("a=ssrc-group:FID ") {
                    ssrcs.extend(group.split_ascii_whitespace().skip(1).map(str::to_owned));
                }
            }
        }
        for line in section {
            let trimmed = line.trim_end();
            if without_candidates && trimmed.starts_with("a=candidate:") {
                continue;
            }
            if !payload_types.is_empty() || !ssrcs.is_empty() {
                let attribute_of = |prefix: &str| {
                    trimmed
                        .strip_prefix(prefix)
                        .and_then(|rest| rest.split([' ', ':']).next())
                        .map(str::to_owned)
                };
                if [
                    attribute_of("a=rtpmap:"),
                    attribute_of("a=fmtp:"),
                    attribute_of("a=rtcp-fb:"),
                ]
                .iter()
                .flatten()
                .any(|payload_type| payload_types.contains(payload_type))
                {
                    continue;
                }
                if trimmed.starts_with("a=ssrc-group:FID ")
                    || attribute_of("a=ssrc:").is_some_and(|ssrc| ssrcs.contains(&ssrc))
                {
                    continue;
                }
                if trimmed.starts_with("m=") {
                    let mut fields: Vec<&str> = trimmed.split(' ').collect();
                    let formats = fields.split_off(3.min(fields.len()));
                    fields.extend(formats.into_iter().filter(|format| !payload_types.contains(*format)));
                    result.push_str(&fields.join(" "));
                    result.push_str(&line[trimmed.len()..]);
                    continue;
                }
            }
            result.push_str(line);
        }
    }
    result
}

/// Preserves the payload type order from each media section's m= line.
fn codecs_by_mid(sdp: &str) -> HashMap<String, Vec<rtc::rtp_transceiver::rtp_sender::RTCRtpCodecParameters>> {
    use rtc::rtp_transceiver::rtp_sender::{RTCRtpCodec, RTCRtpCodecParameters};
    let mut result = HashMap::new();
    let mut sections: Vec<Vec<&str>> = Vec::new();
    for line in sdp.lines().map(str::trim) {
        if line.starts_with("m=") {
            sections.push(Vec::new());
        }
        if let Some(section) = sections.last_mut() {
            section.push(line);
        }
    }
    for section in sections {
        let Some(media) = section.first().and_then(|line| line.strip_prefix("m=")) else {
            continue;
        };
        let mut fields = media.split(' ');
        let kind = fields.next().unwrap_or_default().to_owned();
        let formats: Vec<&str> = fields.skip(2).collect();
        let mut mid = None;
        let mut encodings = HashMap::new();
        let mut format_parameters = HashMap::new();
        for line in &section {
            if let Some(value) = line.strip_prefix("a=mid:") {
                mid = Some(value.to_owned());
            } else if let Some((payload_type, encoding)) =
                line.strip_prefix("a=rtpmap:").and_then(|rest| rest.split_once(' '))
            {
                encodings.insert(payload_type.to_owned(), encoding.to_owned());
            } else if let Some((payload_type, parameters)) =
                line.strip_prefix("a=fmtp:").and_then(|rest| rest.split_once(' '))
            {
                format_parameters.insert(payload_type.to_owned(), parameters.to_owned());
            }
        }
        let Some(mid) = mid else {
            continue;
        };
        let codecs = formats
            .iter()
            .filter_map(|format| {
                let payload_type = format.parse().ok()?;
                let mut encoding = encodings.get(*format)?.split('/');
                let name = encoding.next()?;
                Some(RTCRtpCodecParameters {
                    rtp_codec: RTCRtpCodec {
                        mime_type: format!("{kind}/{name}"),
                        clock_rate: encoding.next()?.parse().ok()?,
                        channels: encoding.next().and_then(|channels| channels.parse().ok()).unwrap_or(0),
                        sdp_fmtp_line: format_parameters.get(*format).cloned().unwrap_or_default(),
                        rtcp_feedback: Vec::new(),
                    },
                    payload_type,
                })
            })
            .collect();
        result.insert(mid, codecs);
    }
    result
}

/// Set track codecs before applying the description, which may start the senders.
async fn describe_sent_codecs(state: &Arc<State>, pc_id: u64, sdp: &str) {
    let codecs = codecs_by_mid(sdp);
    if codecs.is_empty() {
        return;
    }
    let (video, audio): (Vec<_>, Vec<_>) = {
        let registry = state.registry.lock().await;
        let with_transceiver = |id: &u64| {
            registry
                .transceivers
                .get(id)
                .map(|(_, transceiver)| transceiver.clone())
        };
        (
            registry
                .video_tracks
                .iter()
                .filter(|(_, (owner, _))| *owner == pc_id)
                .filter_map(|(id, (_, track))| Some((with_transceiver(id)?, track.clone())))
                .collect(),
            registry
                .audio_tracks
                .iter()
                .filter(|(_, (owner, _))| *owner == pc_id)
                .filter_map(|(id, (_, track))| Some((with_transceiver(id)?, track.clone())))
                .collect(),
        )
    };
    async fn sender_and_codecs<'a>(
        transceiver: &Arc<dyn RtpTransceiver>,
        codecs: &'a HashMap<String, Vec<rtc::rtp_transceiver::rtp_sender::RTCRtpCodecParameters>>,
    ) -> Option<(
        Arc<dyn RtpSender>,
        &'a [rtc::rtp_transceiver::rtp_sender::RTCRtpCodecParameters],
    )> {
        let mid = transceiver.mid().await.ok().flatten()?;
        let codecs = codecs.get(&mid)?;
        Some((transceiver.sender().await.ok().flatten()?, codecs))
    }
    for (transceiver, track) in video {
        if let Some((sender, codecs)) = sender_and_codecs(&transceiver, &codecs).await
            && let Err(error) = track.describe_codec_from(&sender, codecs).await
        {
            log::debug!("describing a video sender's codec failed: {error}");
        }
    }
    for (transceiver, track) in audio {
        if let Some((sender, codecs)) = sender_and_codecs(&transceiver, &codecs).await
            && let Some(opus) = codecs
                .iter()
                .find(|codec| codec.rtp_codec.mime_type.eq_ignore_ascii_case("audio/opus"))
            && let Err(error) = track.describe_codec(&sender, opus.rtp_codec.clone()).await
        {
            log::debug!("describing an audio sender's codec failed: {error}");
        }
    }
}

async fn signaling_state_of(pc: &SharedPeerConnection) -> &'static str {
    if let Some(description) = pc.pending_local_description().await {
        return match description.sdp_type {
            RTCSdpType::Pranswer => "have-local-pranswer",
            _ => "have-local-offer",
        };
    }
    if let Some(description) = pc.pending_remote_description().await {
        return match description.sdp_type {
            RTCSdpType::Pranswer => "have-remote-pranswer",
            _ => "have-remote-offer",
        };
    }
    "stable"
}

async fn transceiver_states(state: &Arc<State>, pc_id: u64) -> Vec<TransceiverState> {
    // Assign IDs to remote transceivers when replying to the first description that includes them,
    // so the renderer gets their state before their tracks. Ordered requests ensure that locally
    // created transceivers already have IDs.
    if let Some(pc) = find_pc(state, pc_id).await {
        let transceivers = pc.get_transceivers().await;
        let mut registry = state.registry.lock().await;
        for transceiver in transceivers {
            remember_remote_transceiver(state, &mut registry, pc_id, transceiver);
        }
    }
    let transceivers: Vec<_> = state
        .registry
        .lock()
        .await
        .transceivers
        .iter()
        .filter(|(_, (owner, _))| *owner == pc_id)
        .map(|(id, (_, transceiver))| (*id, transceiver.clone()))
        .collect();
    let mut states = Vec::with_capacity(transceivers.len());
    for (transceiver_id, transceiver) in transceivers {
        let mid = transceiver.mid().await.ok().flatten();
        let current_direction = match transceiver.current_direction().await {
            Ok(RTCRtpTransceiverDirection::Unspecified) | Err(_) => None,
            Ok(direction) => Some(direction.to_string().as_str().into()),
        };
        states.push(TransceiverState {
            transceiver_id,
            mid: mid.map(|mid| mid.as_str().into()),
            current_direction,
        });
    }
    states
}

/// Returns the renderer's transceiver ID, allocating one if needed, or 0 at the transceiver limit.
fn remember_remote_transceiver(
    state: &State,
    registry: &mut Registry,
    pc_id: u64,
    transceiver: Arc<dyn RtpTransceiver>,
) -> u64 {
    if let Some((id, _)) = registry
        .transceivers
        .iter()
        .find(|(_, (owner, registered))| *owner == pc_id && registered.id() == transceiver.id())
    {
        return *id;
    }
    if registry.transceivers.len() >= MAX_TRANSCEIVERS {
        return 0;
    }
    let id = state.next_remote_transceiver_id.fetch_add(1, Ordering::Relaxed);
    registry.transceivers.insert(id, (pc_id, transceiver));
    id
}

fn log_sdp_summary(pc_id: u64, sdp_type: &str, sdp: &str) {
    let mut m_count = 0usize;
    let mut ssrc_count = 0usize;
    let mut extmaps: Vec<String> = Vec::new();
    let mut m_lines: Vec<String> = Vec::new();
    let mut directions: Vec<String> = Vec::new();
    let mut mids: Vec<String> = Vec::new();
    for line in sdp.lines() {
        let line = line.trim();
        if line.starts_with("m=") {
            m_count += 1;
            m_lines.push(line.to_string());
        } else if let Some(rest) = line.strip_prefix("a=") {
            if rest.starts_with("ssrc:") {
                ssrc_count += 1;
            } else if rest.starts_with("extmap:") {
                if !extmaps.contains(&rest.to_string()) {
                    extmaps.push(rest.to_string());
                }
            } else if rest == "sendrecv" || rest == "recvonly" || rest == "sendonly" || rest == "inactive" {
                directions.push(rest.to_string());
            } else if let Some(mid) = rest.strip_prefix("mid:") {
                mids.push(mid.to_string());
            }
        }
    }
    log::info!(
        "{sdp_type} SDP pc_id={pc_id} m_sections={m_count} ssrc_lines={ssrc_count} extmaps={} directions={:?} mids={:?}",
        extmaps.len(),
        directions,
        mids,
    );
    for ext in &extmaps {
        log::info!("  extmap: {ext}");
    }
    for m in m_lines.iter().take(3) {
        log::info!("  m=: {m}");
    }
}

fn extract_candidate_lines(sdp: &str) -> Vec<RTCIceCandidateInit> {
    let mut out = Vec::new();
    let mut section: Vec<String> = Vec::new();
    let mut mid = None;
    let mut index: Option<u16> = None;
    let flush =
        |out: &mut Vec<RTCIceCandidateInit>, section: &mut Vec<String>, mid: &Option<String>, index: Option<u16>| {
            for candidate in section.drain(..) {
                out.push(RTCIceCandidateInit {
                    candidate,
                    sdp_mid: mid.clone(),
                    sdp_mline_index: index,
                    ..Default::default()
                });
            }
        };
    for line in sdp.lines().map(str::trim) {
        if line.starts_with("m=") {
            flush(&mut out, &mut section, &mid, index);
            mid = None;
            index = Some(index.map_or(0, |i| i + 1));
        } else if let Some(value) = line.strip_prefix("a=mid:") {
            mid = Some(value.to_owned());
        } else if let Some(candidate) = line.strip_prefix("a=candidate:") {
            let candidate = format!("candidate:{candidate}");
            if !section.contains(&candidate) {
                section.push(candidate);
            }
        }
    }
    flush(&mut out, &mut section, &mid, index);
    out
}

fn parse_session_description(sdp_type: &str, sdp: String) -> Option<RTCSessionDescription> {
    // A local description without SDP stands for the offer or answer that was created last (RFC 9429, section 5.4).
    let last_created = |sdp_type| {
        let mut description = RTCSessionDescription::default();
        description.sdp_type = sdp_type;
        Ok(description)
    };
    let result = match sdp_type.to_ascii_lowercase().as_str() {
        "offer" if sdp.is_empty() => last_created(RTCSdpType::Offer),
        "answer" if sdp.is_empty() => last_created(RTCSdpType::Answer),
        "pranswer" if sdp.is_empty() => last_created(RTCSdpType::Pranswer),
        "offer" => RTCSessionDescription::offer(sdp),
        "answer" => RTCSessionDescription::answer(sdp),
        "pranswer" => RTCSessionDescription::pranswer(sdp),
        "rollback" => {
            let mut description = RTCSessionDescription::default();
            description.sdp_type = RTCSdpType::Rollback;
            Ok(description)
        }
        other => {
            log::warn!("unknown sdp type: {other}");
            return None;
        }
    };
    match result {
        Ok(d) => Some(d),
        Err(e) => {
            log::warn!("session description parse: {e}");
            None
        }
    }
}

fn hide_related_address(candidate: &str) -> String {
    let mut fields: Vec<&str> = candidate.split(' ').collect();
    for index in 0..fields.len().saturating_sub(1) {
        match fields[index] {
            "raddr" => fields[index + 1] = "0.0.0.0",
            "rport" => fields[index + 1] = "0",
            _ => {}
        }
    }
    fields.join(" ")
}

/// webrtc-rs blocks the connection until each callback returns. Run work that queries the connection
/// in a separate task to avoid deadlock.
struct PeerEvents {
    pc_id: u64,
    // Never forward the synthetic candidate gathered without network access.
    passes_on_candidates: bool,
    hides_host_addresses: bool,
    state: std::sync::Weak<State>,
    writer: SharedWriter,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for PeerEvents {
    async fn on_negotiation_needed(&self) {
        let _ = self.writer.post(Client::OnNegotiationNeeded { pc_id: self.pc_id });
    }

    async fn on_ice_candidate(&self, event: RTCPeerConnectionIceEvent) {
        if !self.passes_on_candidates {
            return;
        }
        let Ok(json) = event.candidate.to_json() else {
            return;
        };
        // webrtc-rs replaces only the configured address with an mDNS name. Other addresses pass through.
        if self.hides_host_addresses
            && event.candidate.typ == RTCIceCandidateType::Host
            && event.candidate.address.parse::<std::net::IpAddr>().is_ok()
        {
            log::warn!(
                "pc_id={}: not passing on a host candidate without an mDNS name",
                self.pc_id
            );
            return;
        }
        let mut candidate = json.candidate;
        // Like Chromium, hide the source address in reflexive and relayed candidates too.
        if self.hides_host_addresses {
            candidate = hide_related_address(&candidate);
        }
        let _ = self.writer.post(Client::OnIceCandidate {
            pc_id: self.pc_id,
            candidate: Some(candidate.into()),
            sdp_mid: json.sdp_mid.map(Into::into),
            sdp_mline_index: json.sdp_mline_index.map(u32::from),
        });
    }

    async fn on_ice_candidate_error(&self, event: RTCPeerConnectionIceErrorEvent) {
        let _ = self.writer.post(Client::OnIceCandidateError {
            pc_id: self.pc_id,
            address: (!event.address.is_empty()).then(|| event.address.into()),
            port: (event.port != 0).then_some(event.port),
            url: event.url.into(),
            error_code: event.error_code,
            error_text: event.error_text.into(),
        });
    }

    // We report the state when applying each description. By the time this callback runs,
    // the renderer may already have received a newer state.
    async fn on_signaling_state_change(&self, _: RTCSignalingState) {}

    async fn on_ice_connection_state_change(&self, state: RTCIceConnectionState) {
        let _ = self.writer.post(Client::OnIceConnectionState {
            pc_id: self.pc_id,
            state: state.to_string().into(),
        });
    }

    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        // A null candidate signals the end of gathering to the renderer.
        if state == RTCIceGatheringState::Complete {
            let _ = self.writer.post(Client::OnIceCandidate {
                pc_id: self.pc_id,
                candidate: None,
                sdp_mid: None,
                sdp_mline_index: None,
            });
        }
        let _ = self.writer.post(Client::OnIceGatheringState {
            pc_id: self.pc_id,
            state: state.to_string().into(),
        });
    }

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        let _ = self.writer.post(Client::OnConnectionState {
            pc_id: self.pc_id,
            state: state.to_string().into(),
        });
    }

    async fn on_data_channel(&self, dc: Arc<dyn DataChannel>) {
        let Some(state) = self.state.upgrade() else {
            return;
        };
        tokio::spawn(accept_data_channel(state, self.pc_id, dc));
    }

    async fn on_track(&self, track: Arc<dyn TrackRemote>) {
        let Some(state) = self.state.upgrade() else {
            return;
        };
        tokio::spawn(accept_track(state, self.pc_id, track));
    }
}

async fn accept_data_channel(state: Arc<State>, pc_id: u64, dc: Arc<dyn DataChannel>) {
    if state.registry.lock().await.data_channels.len() >= MAX_DATA_CHANNELS {
        log::warn!("refusing a data channel from the remote peer: too many data channels");
        let _ = dc.close().await;
        return;
    }
    let channel_id = state.next_remote_channel_id.fetch_add(1, Ordering::Relaxed);
    let stream_id = match find_pc(&state, pc_id).await {
        Some(pc) => stream_id_of(&pc, &dc).await,
        None => None,
    };
    let _ = state.writer.post(Client::OnDataChannel {
        pc_id,
        channel_id,
        label: dc.label().await.unwrap_or_default().into(),
        ordered: dc.ordered().await.unwrap_or(true),
        max_packet_life_time: dc.max_packet_life_time().await.ok().flatten(),
        max_retransmits: dc.max_retransmits().await.ok().flatten(),
        protocol: dc.protocol().await.unwrap_or_default().into(),
        negotiated: dc.negotiated().await.unwrap_or(false),
        id: stream_id,
    });
    wire_data_channel_events(&state, channel_id, &dc);
    let mut registry = state.registry.lock().await;
    registry.channel_owners.insert(channel_id, pc_id);
    registry.data_channels.insert(channel_id, dc);
}

/// The SCTP stream ID is available in the channel statistics but absent from the data channel API.
async fn stream_id_of(pc: &SharedPeerConnection, dc: &Arc<dyn DataChannel>) -> Option<u16> {
    let report = pc.get_stats(std::time::Instant::now(), StatsSelector::None).await;
    match report.get(&format!("RTCDataChannel_{}", dc.id()))? {
        RTCStatsReportEntry::DataChannel(stats) => Some(stats.data_channel_identifier),
        _ => None,
    }
}

async fn accept_track(state: Arc<State>, pc_id: u64, track: Arc<dyn TrackRemote>) {
    // FIXME: Allocate monotonic receiver IDs instead of deriving them from SSRCs.
    let ssrc = track.ssrcs().await.first().copied().unwrap_or(0);
    let receiver_id = u64::from(ssrc);
    let track_id = track.track_id().await;
    let mut receiver = None;
    let mut transceiver_id = 0;
    if let Some(pc) = find_pc(&state, pc_id).await {
        for candidate_transceiver in pc.get_transceivers().await {
            let Ok(Some(candidate)) = candidate_transceiver.receiver().await else {
                continue;
            };
            if candidate.track().track_id().await != track_id {
                continue;
            }
            receiver = Some(candidate);
            let mut registry = state.registry.lock().await;
            transceiver_id = remember_remote_transceiver(&state, &mut registry, pc_id, candidate_transceiver);
            break;
        }
    }
    let kind = track.kind().await.to_string();
    let stream_id = track.stream_id().await;
    log::info!(
        "on_track pc_id={pc_id} transceiver_id={transceiver_id} kind={kind} ssrc={ssrc} id={track_id} stream_id={stream_id}"
    );
    let remote = Arc::new(RemoteTrack {
        pc_id,
        receiver_id,
        transceiver_id,
        kind: kind.clone(),
        stream_id,
        track: track.clone(),
        ended: std::sync::atomic::AtomicBool::new(false),
    });
    state
        .registry
        .lock()
        .await
        .remote_tracks
        .insert(receiver_id, remote.clone());
    remote.announce(&state.writer);
    let writer = state.writer.clone();
    let received_audio_writer = state.received_audio_writer.get().cloned();
    // Reading a track must not keep the service alive.
    let weak_state = Arc::downgrade(&state);
    drop(state);
    match kind.as_str() {
        "video" => forward_video_track(remote, writer).await,
        "audio" => {
            let header_extensions = match receiver {
                Some(receiver) => receiver
                    .get_parameters()
                    .await
                    .map(|parameters| parameters.rtp_parameters.header_extensions)
                    .unwrap_or_default(),
                None => Vec::new(),
            };
            forward_audio_track(remote, header_extensions, writer, received_audio_writer).await;
        }
        _ => {}
    }
    if let Some(state) = weak_state.upgrade() {
        state.registry.lock().await.remote_tracks.remove(&receiver_id);
    }
}

struct RemoteTrack {
    pc_id: u64,
    receiver_id: u64,
    transceiver_id: u64,
    kind: String,
    stream_id: String,
    track: Arc<dyn TrackRemote>,
    // True once the renderer has been notified that the muted track ended.
    ended: std::sync::atomic::AtomicBool,
}

impl RemoteTrack {
    fn announce(&self, writer: &SharedWriter) {
        let _ = writer.post(Client::OnTrack {
            pc_id: self.pc_id,
            receiver_id: self.receiver_id,
            transceiver_id: self.transceiver_id,
            kind: self.kind.as_str().into(),
            stream_ids: vec![self.stream_id.as_str().into()],
        });
    }

    /// Returns the next RTP packet or None when the track ends. webrtc-rs retains muted tracks,
    /// but the renderer treats mute as the end of a track, so announce it again on unmute.
    async fn next_packet(&self, writer: &SharedWriter) -> Option<rtc::rtp::Packet> {
        loop {
            match self.track.poll().await? {
                TrackRemoteEvent::OnRtpPacket(packet) => {
                    if !self.ended.load(Ordering::SeqCst) {
                        return Some(packet);
                    }
                }
                TrackRemoteEvent::OnMute => {
                    if !self.ended.swap(true, Ordering::SeqCst) {
                        log::debug!("pc_id={} receiver_id={}: muted", self.pc_id, self.receiver_id);
                        let _ = writer.post(Client::OnTrackEnded {
                            pc_id: self.pc_id,
                            receiver_id: self.receiver_id,
                        });
                    }
                }
                TrackRemoteEvent::OnUnmute => {
                    if self.ended.swap(false, Ordering::SeqCst) {
                        log::debug!("pc_id={} receiver_id={}: unmuted", self.pc_id, self.receiver_id);
                        self.announce(writer);
                    }
                }
                TrackRemoteEvent::OnEnded => return None,
                _ => {}
            }
        }
    }
}

async fn forward_audio_track(
    remote: Arc<RemoteTrack>,
    header_extensions: Vec<rtc::rtp_transceiver::rtp_sender::RTCRtpHeaderExtensionParameters>,
    writer: SharedWriter,
    received_audio_writer: Option<Arc<Transport>>,
) {
    let (pc_id, receiver_id) = (remote.pc_id, remote.receiver_id);
    let extension_id = |uri: &str| {
        header_extensions
            .iter()
            .find(|extension| extension.uri == uri)
            .and_then(|extension| u8::try_from(extension.id).ok())
    };
    let ssrc_level_id = extension_id("urn:ietf:params:rtp-hdrext:ssrc-audio-level");
    let csrc_level_id = extension_id("urn:ietf:params:rtp-hdrext:csrc-audio-level");
    while let Some(packet) = remote.next_packet(&writer).await {
        let Some(received_audio_writer) = &received_audio_writer else {
            continue;
        };
        // Drop late audio to let the renderer catch up.
        if packet.payload.is_empty() || received_audio_writer.pending_message_count() > MAX_PENDING_OUTGOING_MESSAGES {
            continue;
        }
        let header = &packet.header;
        let _ = send(
            received_audio_writer,
            0,
            received_audio::PacketReceived {
                pc_id,
                receiver_id,
                ssrc: header.ssrc,
                csrcs: header.csrc.clone(),
                audio_level: ssrc_level_id
                    .and_then(|id| header.get_extension(id))
                    .and_then(|data| data.first().map(|level| level & 0x7f)),
                csrc_levels: csrc_level_id
                    .and_then(|id| header.get_extension(id))
                    .filter(|data| data.len() == header.csrc.len())
                    .map_or_else(Vec::new, |data| data.iter().map(|level| level & 0x7f).collect()),
                rtp_timestamp: header.timestamp,
                sequence_number: header.sequence_number,
                payload_type: header.payload_type,
                payload: packet.payload.to_vec(),
            },
        );
    }
    let _ = writer.post(Client::OnTrackEnded { pc_id, receiver_id });
}

/// Asks the sender of a received video track for a key frame.
async fn send_picture_loss_indication(track: &dyn TrackRemote, media_ssrc: u32) {
    use rtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
    let packet = PictureLossIndication {
        sender_ssrc: 0,
        media_ssrc,
    };
    if let Err(error) = track.write_rtcp(vec![Box::new(packet)]).await {
        log::debug!("sending a picture loss indication for ssrc={media_ssrc} failed: {error}");
    }
}

/// Reads a remote video track until it ends, sending the renderer every frame that it can decode.
async fn forward_video_track(remote: Arc<RemoteTrack>, writer: SharedWriter) {
    let (pc_id, receiver_id, track) = (remote.pc_id, remote.receiver_id, remote.track.clone());
    use crate::video::{FrameAssembler, VideoCodec};

    // Avoid overwhelming the sender with key frame requests during packet loss.
    const MINIMUM_KEY_FRAME_REQUEST_INTERVAL: Duration = Duration::from_millis(500);

    let mut assembler: Option<(u8, FrameAssembler)> = None;
    let mut unsupported_payload_type = None;
    let mut last_key_frame_request: Option<tokio::time::Instant> = None;
    loop {
        let Some(packet) = remote.next_packet(&writer).await else {
            let _ = writer.post(Client::OnTrackEnded { pc_id, receiver_id });
            return;
        };
        // Padding shares the media payload type and consumes sequence numbers, so notify the assembler.
        // Before the first media packet, there is no sequence gap to account for.
        if packet.payload.is_empty() {
            if let Some((_, assembler)) = assembler.as_mut() {
                assembler.push(packet);
            }
            continue;
        }

        let ssrc = packet.header.ssrc;
        let payload_type = packet.header.payload_type;
        if assembler
            .as_ref()
            .is_none_or(|(assembled_type, _)| *assembled_type != payload_type)
        {
            if unsupported_payload_type == Some(payload_type) {
                continue;
            }
            let mime_type = track.codec(ssrc).await.map(|codec| codec.mime_type).unwrap_or_default();
            let Some(codec) = VideoCodec::from_mime_type(&mime_type) else {
                log::warn!("pc_id={pc_id} track_ssrc={ssrc}: no way to receive {mime_type} (pt={payload_type})");
                unsupported_payload_type = Some(payload_type);
                assembler = None;
                continue;
            };
            log::info!("pc_id={pc_id} track_ssrc={ssrc}: receiving {mime_type} (pt={payload_type})");
            assembler = Some((payload_type, FrameAssembler::new(codec)));
        }
        let Some((_, assembler)) = assembler.as_mut() else {
            continue;
        };

        for frame in assembler.push(packet) {
            // Late video is useless, so it's dropped while the renderer catches up, which leaves the frames that
            // follow without what they depend on.
            if assembler.is_waiting_for_key_frame() && !frame.is_key_frame {
                continue;
            }
            if writer.pending_message_count() > MAX_PENDING_MESSAGES_FOR_VIDEO {
                assembler.wait_for_key_frame();
                continue;
            }
            let _ = writer.post(Client::OnEncodedVideoFrame {
                pc_id,
                receiver_id,
                ssrc,
                csrcs: frame.csrcs,
                rtp_timestamp: frame.rtp_timestamp,
                payload_type,
                codec: assembler.codec().name().into(),
                is_key_frame: frame.is_key_frame,
                payload: frame.data.to_vec(),
            });
        }

        if assembler.is_waiting_for_key_frame()
            && last_key_frame_request.is_none_or(|last| last.elapsed() >= MINIMUM_KEY_FRAME_REQUEST_INTERVAL)
        {
            last_key_frame_request = Some(tokio::time::Instant::now());
            send_picture_loss_indication(&*track, ssrc).await;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn static_payload_types_get_their_rtpmap_lines() {
        let sdp = "v=0\r\no=- 1 1 IN IP4 0.0.0.0\r\ns=-\r\nt=0 0\r\n\
                   m=audio 9 UDP/TLS/RTP/SAVPF 111 9 13 0\r\na=rtpmap:111 opus/48000/2\r\na=rtpmap:0 PCMU/8000\r\n\
                   m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=sctp-port:5000\r\n";
        let expected = "v=0\r\no=- 1 1 IN IP4 0.0.0.0\r\ns=-\r\nt=0 0\r\n\
                        m=audio 9 UDP/TLS/RTP/SAVPF 111 9 13 0\r\na=rtpmap:111 opus/48000/2\r\na=rtpmap:0 PCMU/8000\r\n\
                        a=rtpmap:9 G722/8000\r\na=rtpmap:13 CN/8000\r\n\
                        m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=sctp-port:5000\r\n";
        assert_eq!(super::add_rtpmap_lines_for_static_payload_types(sdp), expected);
    }

    #[test]
    fn media_lines_are_split_on_any_whitespace() {
        let sdp = "v=0\r\nm=audio  9 UDP/TLS/RTP/SAVPF 111\t13\r\na=rtpmap:111 opus/48000/2\r\n";
        let expected =
            "v=0\r\nm=audio  9 UDP/TLS/RTP/SAVPF 111\t13\r\na=rtpmap:111 opus/48000/2\r\na=rtpmap:13 CN/8000\r\n";
        assert_eq!(super::add_rtpmap_lines_for_static_payload_types(sdp), expected);
    }

    #[test]
    fn an_sdp_with_every_rtpmap_line_is_unchanged() {
        let sdp = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111 101\r\na=rtpmap:111 opus/48000/2\r\na=rtpmap:101 telephone-event/8000\r\n";
        assert_eq!(super::add_rtpmap_lines_for_static_payload_types(sdp), sdp);
    }

    use super::*;
    use libipc_rust::EndpointMessage;
    use rtc::media_stream::MediaStreamTrack;
    use rtc::peer_connection::configuration::media_engine::MediaEngine;
    use rtc::rtp_transceiver::rtp_sender::{RTCRtpCodec, RTCRtpCodingParameters, RTCRtpEncodingParameters};
    use rtc::statistics::stats::{RTCStats, RTCStatsType};
    use webrtc::media_stream::track_local::static_sample::TrackLocalStaticSample;
    use webrtc::peer_connection::{PeerConnection, PeerConnectionBuilder};

    struct NoEvents;
    impl PeerConnectionEventHandler for NoEvents {}

    async fn remote_peer(media_engine: MediaEngine) -> impl PeerConnection {
        PeerConnectionBuilder::new()
            .with_media_engine(media_engine)
            .with_handler(Arc::new(NoEvents))
            .with_udp_addrs(vec!["0.0.0.0:0"])
            .build()
            .await
            .unwrap()
    }

    async fn local_description_with_candidates(pc: &(impl PeerConnection + ?Sized)) -> RTCSessionDescription {
        for _ in 0..100 {
            if let Some(description) = pc.local_description().await
                && description.sdp.contains("a=candidate:")
            {
                return description;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no candidates were gathered");
    }

    const CONFIG: &str = r#"{"ice_servers":[],"ice_transport_policy":"all","bundle_policy":"balanced","ice_candidate_pool_size":0,"host_candidates":"exposed"}"#;

    fn configuration_with_urls(urls: &[&str]) -> String {
        serde_json::json!({
            "ice_servers": [{ "urls": urls, "username": "user", "credential": "password" }],
            "ice_transport_policy": "all",
            "bundle_policy": "balanced",
            "ice_candidate_pool_size": 0,
            "host_candidates": "obfuscated",
        })
        .to_string()
    }

    // The renderer's end has to stay open for the state to send anything.
    fn new_state(network_access: NetworkAccess) -> (Arc<State>, Transport) {
        let (writer, renderer) = crate::ipc::create_paired_transports().unwrap();
        (Arc::new(State::new(connect(writer).0, network_access)), renderer)
    }

    #[test]
    fn forwards_ice_configuration() {
        let config = parse_configuration(r#"{"ice_servers":[{"urls":["turn:localhost:3478"],"username":"user","credential":"password"}],"ice_transport_policy":"relay","bundle_policy":"max-bundle","ice_candidate_pool_size":2,"host_candidates":"obfuscated"}"#, NetworkAccess::Allowed).unwrap();
        assert_eq!(config.local_network, LocalNetwork::Obfuscated);
        assert_eq!(config.ice_servers[0].urls, ["turn:localhost:3478"]);
        assert_eq!(config.ice_servers[0].username, "user");
        assert_eq!(config.ice_servers[0].credential, "password");
        assert_eq!(config.ice_transport_policy, RTCIceTransportPolicy::Relay);
        assert_eq!(config.bundle_policy, RTCBundlePolicy::MaxBundle);
        assert_eq!(config.ice_candidate_pool_size, 2);
    }

    #[test]
    fn keeps_only_reachable_ice_servers() {
        let urls = [
            "stun:192.0.2.1:3478",
            "stun:192.0.2.1:22",
            "turn:192.0.2.1:443?transport=udp",
            "turn:192.0.2.1:3478?transport=tcp",
            "turns:192.0.2.1:5349",
            "stun:192.0.2.1:53",
        ];
        let parsed = parse_configuration(&configuration_with_urls(&urls), NetworkAccess::Allowed).unwrap();
        assert_eq!(
            parsed.ice_servers[0].urls,
            [
                "stun:192.0.2.1:3478",
                "turn:192.0.2.1:443?transport=udp",
                "stun:192.0.2.1:53"
            ]
        );
        assert!(
            parse_configuration(
                &configuration_with_urls(&["http://example.com"]),
                NetworkAccess::Allowed
            )
            .is_err()
        );
        let too_many = vec!["stun:192.0.2.1:3478"; MAX_ICE_SERVER_URLS + 1];
        assert!(parse_configuration(&configuration_with_urls(&too_many), NetworkAccess::Allowed).is_err());
    }

    #[test]
    fn a_helper_without_network_access_gathers_nothing() {
        let parsed = parse_configuration(
            &configuration_with_urls(&["stun:192.0.2.1:3478"]),
            NetworkAccess::Denied,
        )
        .unwrap();
        assert!(parsed.ice_servers.is_empty());
        assert_eq!(parsed.local_network, LocalNetwork::Unavailable);
    }

    #[test]
    fn remote_sdp_omits_only_usable_syntax_for_legacy_ssltcp() {
        let udp = "a=candidate:1 1 udp 1 192.0.2.1 9 typ host\r\n";
        let ssltcp = "a=candidate:2 1 ssltcp 1 192.0.2.2 443 typ host\r\n";
        let malformed = "a=candidate:2 1 ssltcp 1 192.0.2.2 bad typ host\r\n";
        assert_eq!(
            remove_unusable_candidates(&format!("{udp}{ssltcp}{malformed}")),
            format!("{udp}{malformed}")
        );
    }

    #[test]
    fn candidates_with_host_names_are_dropped() {
        assert!(candidate_needs_name_resolution(
            "candidate:1 1 udp 2130706431 media.example.com 3478 typ host"
        ));
        assert!(!candidate_needs_name_resolution(
            "candidate:1 1 udp 2130706431 192.0.2.1 3478 typ host"
        ));
        assert!(!candidate_needs_name_resolution(
            "candidate:1 1 udp 2130706431 0d4d6f1c-2a3b-4c5d-8e9f-0a1b2c3d4e5f.local 3478 typ host"
        ));
        let sdp = "v=0\r\na=candidate:1 1 udp 1 media.example.com 3478 typ host\r\na=candidate:2 1 udp 1 192.0.2.1 3478 typ host\r\n";
        assert_eq!(
            remove_unusable_candidates(sdp),
            "v=0\r\na=candidate:2 1 udp 1 192.0.2.1 3478 typ host\r\n"
        );
    }

    #[tokio::test]
    async fn ice_server_names_are_looked_up_through_the_renderer() {
        use crate::ipc::ClientMessage;
        let (state, renderer) = new_state(NetworkAccess::Allowed);
        let renderer = std::thread::spawn(move || {
            let (bytes, attachments) = renderer.receive().unwrap().into_parts();
            let header = libipc_rust::MessageHeader::read(bytes.as_ref()).unwrap();
            let ClientMessage::ResolveHost(request) = ClientMessage::decode(bytes.as_ref(), attachments).unwrap()
            else {
                panic!("expected a host lookup");
            };
            assert_eq!(to_string(request.host), "stun.example");
            crate::ipc::send(
                &renderer,
                header.request_id,
                Client::ResolveHostResponse {
                    addresses: vec!["192.0.2.1".to_owned().into(), "2001:db8::1".to_owned().into()],
                },
            )
            .unwrap();
        });
        let servers = resolve_ice_servers(
            &state,
            vec![RTCIceServer {
                urls: vec![
                    "stun:stun.example:3478".to_owned(),
                    "stun:198.51.100.1:3478".to_owned(),
                    "stun:stun.example:3479".to_owned(),
                ],
                ..Default::default()
            }],
        )
        .await;
        renderer.join().unwrap();
        // The renderer answers a single lookup, so both URLs naming the host share it.
        assert_eq!(
            servers[0].urls,
            ["stun:192.0.2.1:3478", "stun:198.51.100.1:3478", "stun:192.0.2.1:3479"]
        );
    }

    fn post<M: EndpointMessage>(renderer: &Transport, message: M) {
        crate::ipc::send(renderer, 1, message).unwrap();
    }

    /// Waits for the service's next message to the renderer, which may be a client event or a synchronous answer.
    fn receive(renderer: &Transport) -> Result<crate::ipc::ClientMessage, Message> {
        let (bytes, attachments) = renderer.receive().expect("the service hung up").into_parts();
        // None of the messages these tests expect carry attachments.
        match crate::ipc::ClientMessage::decode(bytes.as_ref(), Vec::new()) {
            Ok(message) => Ok(message),
            Err(_) => Err(Message::decode(bytes.as_ref(), attachments).expect("an answer from the service")),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn synchronous_requests_do_not_wait_for_host_lookups() {
        use crate::ipc::ClientMessage;
        let (service, renderer) = crate::ipc::create_paired_transports().unwrap();
        let service = tokio::spawn(run(service, NetworkAccess::Allowed));
        let renderer = Arc::new(renderer);

        let elapsed = tokio::task::spawn_blocking({
            let renderer = renderer.clone();
            move || {
                post(
                    &renderer,
                    Server::CreatePeerConnection {
                        pc_id: 1,
                        configuration: configuration_with_urls(&["stun:stun.example:3478"]).into(),
                    },
                );
                assert!(matches!(
                    receive(&renderer),
                    Err(Message::CreatePeerConnectionResponse(_))
                ));
                assert!(matches!(receive(&renderer), Ok(ClientMessage::ResolveHost(_))));

                // The renderer leaves the lookup unanswered while it waits for an answer of its own, as it does in
                // RTCRtpSender::get_parameters().
                let started = std::time::Instant::now();
                post(&renderer, Server::GetSenderSsrc { sender_id: 1 });
                let Err(Message::GetSenderSsrcResponse(response)) = receive(&renderer) else {
                    panic!("expected the sender's SSRC");
                };
                assert_eq!(response.ssrc, 0);
                started.elapsed()
            }
        })
        .await
        .unwrap();
        assert!(
            elapsed < HOST_LOOKUP_TIMEOUT / 2,
            "the answer waited {elapsed:?} for the host lookups"
        );

        drop(renderer);
        tokio::time::timeout(Duration::from_secs(10), service)
            .await
            .expect("the service outlived its renderer")
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn a_peer_connection_id_cannot_be_reused() {
        let (state, _renderer) = new_state(NetworkAccess::Allowed);
        for _ in 0..2 {
            command(
                &state,
                Server::CreatePeerConnection {
                    pc_id: 1,
                    configuration: CONFIG.to_owned().into(),
                },
            )
            .await;
        }
        let first = find_pc(&state, 1).await.unwrap();
        assert_eq!(state.registry.lock().await.pcs.len(), 1);
        command(&state, Server::ClosePeerConnection { pc_id: 1 }).await;
        assert!(state.registry.lock().await.pc_ids.is_empty());
        command(
            &state,
            Server::CreatePeerConnection {
                pc_id: 1,
                configuration: CONFIG.to_owned().into(),
            },
        )
        .await;
        assert!(!Arc::ptr_eq(&first, &find_pc(&state, 1).await.unwrap()));
        command(&state, Server::ClosePeerConnection { pc_id: 1 }).await;
    }

    #[test]
    fn candidates_keep_their_media_section() {
        let candidates = extract_candidate_lines(
            "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=candidate:one\r\na=mid:audio\r\na=candidate:one\r\nm=video 9 UDP/TLS/RTP/SAVPF 96\r\na=mid:video\r\na=candidate:two\r\n",
        );
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].sdp_mid.as_deref(), Some("audio"));
        assert_eq!(candidates[0].sdp_mline_index, Some(0));
        assert_eq!(candidates[1].sdp_mid.as_deref(), Some("video"));
        assert_eq!(candidates[1].sdp_mline_index, Some(1));
    }

    fn candidate_stats(
        stats_type: RTCStatsType,
        id: &str,
        candidate_type: RTCIceCandidateType,
        address: &str,
    ) -> RTCIceCandidateStats {
        RTCIceCandidateStats {
            stats: RTCStats {
                timestamp: rtc::shared::time::SystemInstant::now(std::time::Instant::now()),
                typ: stats_type,
                id: id.to_owned(),
            },
            transport_id: String::new(),
            address: Some(address.to_owned()),
            port: 9,
            protocol: "udp".to_owned(),
            candidate_type,
            priority: 0,
            url: String::new(),
            relay_protocol: Default::default(),
            foundation: String::new(),
            related_address: String::new(),
            related_port: 0,
            username_fragment: String::new(),
            tcp_type: Default::default(),
        }
    }

    #[test]
    fn peer_reflexive_remote_candidates_hide_their_address() {
        let host = RTCIceCandidateType::Host;
        let local = candidate_stats(RTCStatsType::LocalCandidate, "local", host, "local-host.local");
        let signaled = candidate_stats(RTCStatsType::RemoteCandidate, "signaled", host, "remote-host.local");
        let learned = candidate_stats(
            RTCStatsType::RemoteCandidate,
            "learned",
            RTCIceCandidateType::Prflx,
            "192.0.2.1",
        );
        let serialized = serialize_stats_entries(
            [
                RTCStatsReportEntry::LocalCandidate(local),
                RTCStatsReportEntry::RemoteCandidate(signaled),
                RTCStatsReportEntry::RemoteCandidate(learned),
            ]
            .iter(),
        )
        .unwrap();
        assert!(!serialized.contains("192.0.2.1"));
        let entries: serde_json::Value = serde_json::from_str(&serialized).unwrap();
        assert_eq!(entries["local"]["address"], "local-host.local");
        assert_eq!(entries["signaled"]["address"], "remote-host.local");
        assert_eq!(entries["learned"].get("address"), Some(&serde_json::Value::Null));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_helper_without_network_access_still_makes_connections() {
        use crate::ipc::ClientMessage;
        let (state, renderer) = new_state(NetworkAccess::Denied);
        command(
            &state,
            Server::CreatePeerConnection {
                pc_id: 1,
                configuration: CONFIG.to_owned().into(),
            },
        )
        .await;
        command(
            &state,
            Server::AddDataChannel {
                pc_id: 1,
                channel_id: 1,
                label: "test".to_owned().into(),
                ordered: true,
                max_packet_life_time: None,
                max_retransmits: None,
                protocol: String::new().into(),
                negotiated: false,
                id: None,
            },
        )
        .await;
        let pc = find_pc(&state, 1).await.expect("the connection was made");
        let offer = finish_created_description(&state, 1, &pc, pc.create_offer(None).await)
            .await
            .unwrap();
        pc.set_local_description(offer).await.unwrap();
        let messages = tokio::time::timeout(
            Duration::from_secs(10),
            tokio::task::spawn_blocking(move || {
                let mut messages = Vec::new();
                loop {
                    let Ok(message) = receive(&renderer) else {
                        continue;
                    };
                    let is_complete = matches!(&message, ClientMessage::OnIceGatheringState(event)
                        if crate::ipc::to_string(event.state.clone()) == "complete");
                    messages.push(message);
                    if is_complete {
                        return messages;
                    }
                }
            }),
        )
        .await
        .expect("gathering never completed")
        .unwrap();
        assert!(
            !messages
                .iter()
                .any(|message| matches!(message, ClientMessage::OnIceCandidate(event) if event.candidate.is_some())),
            "a connection without network access has no candidates to tell of"
        );
        pc.close().await.unwrap();
    }

    #[test]
    fn refused_retransmission_and_candidates_are_left_out_of_created_descriptions() {
        let sdp = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=mid:0\r\na=rtpmap:111 opus/48000/2\r\na=candidate:1 1 udp 1 192.0.2.1 9 typ host\r\nm=video 9 UDP/TLS/RTP/SAVPF 96 97 98 99\r\na=mid:1\r\na=rtpmap:96 VP8/90000\r\na=rtcp-fb:96 nack\r\na=rtpmap:97 rtx/90000\r\na=fmtp:97 apt=96\r\na=rtpmap:98 VP9/90000\r\na=rtpmap:99 rtx/90000\r\na=fmtp:99 apt=98\r\na=ssrc-group:FID 1 2\r\na=ssrc:1 cname:x\r\na=ssrc:2 cname:x\r\nm=video 9 UDP/TLS/RTP/SAVPF 96 97\r\na=mid:2\r\na=rtpmap:96 VP8/90000\r\na=rtpmap:97 rtx/90000\r\n";
        let edited = edit_created_sdp(sdp, true, &HashSet::from(["1".to_owned()]));
        assert_eq!(
            edited,
            "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=mid:0\r\na=rtpmap:111 opus/48000/2\r\nm=video 9 UDP/TLS/RTP/SAVPF 96 98\r\na=mid:1\r\na=rtpmap:96 VP8/90000\r\na=rtcp-fb:96 nack\r\na=rtpmap:98 VP9/90000\r\na=ssrc:1 cname:x\r\nm=video 9 UDP/TLS/RTP/SAVPF 96 97\r\na=mid:2\r\na=rtpmap:96 VP8/90000\r\na=rtpmap:97 rtx/90000\r\n"
        );
    }

    #[test]
    fn hidden_addresses_are_not_named_as_related_addresses() {
        assert_eq!(
            hide_related_address("candidate:1 1 udp 1 203.0.113.7 5000 typ srflx raddr 192.168.1.2 rport 4000"),
            "candidate:1 1 udp 1 203.0.113.7 5000 typ srflx raddr 0.0.0.0 rport 0"
        );
        assert_eq!(
            hide_related_address("candidate:1 1 udp 1 x.local 5000 typ host"),
            "candidate:1 1 udp 1 x.local 5000 typ host"
        );
    }

    #[test]
    fn rollback_has_the_correct_type() {
        let description = parse_session_description("rollback", String::new()).unwrap();
        assert_eq!(description.sdp_type, RTCSdpType::Rollback);
    }

    async fn command<M: EndpointMessage>(state: &Arc<State>, message: M) {
        let (bytes, attachments) = message.encode_message().unwrap();
        let message = Message::decode(&bytes, attachments).unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            dispatch(
                state,
                Incoming {
                    message,
                    reply_to: ReplyTo::nobody(),
                },
            ),
        )
        .await
        .expect("IPC command deadlocked")
        .unwrap();
    }

    #[tokio::test]
    async fn receive_only_video_accepts_h264_only_answer() {
        use rtc::rtp_transceiver::rtp_sender::RTCRtpCodecParameters;
        let (state, _renderer) = new_state(NetworkAccess::Allowed);
        command(
            &state,
            Server::CreatePeerConnection {
                pc_id: 1,
                configuration: CONFIG.to_owned().into(),
            },
        )
        .await;
        command(
            &state,
            Server::AddTransceiver {
                pc_id: 1,
                transceiver_id: 1,
                kind: "video".to_owned().into(),
                direction: "recvonly".to_owned().into(),
            },
        )
        .await;
        let local = find_pc(&state, 1).await.unwrap();
        // Discord selects H.264 even when no video is being sent.
        let mut media = MediaEngine::default();
        media
            .register_codec(
                RTCRtpCodecParameters {
                    rtp_codec: RTCRtpCodec {
                        mime_type: "video/H264".to_owned(),
                        clock_rate: 90000,
                        sdp_fmtp_line: "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f"
                            .to_owned(),
                        ..Default::default()
                    },
                    payload_type: 102,
                },
                RtpCodecKind::Video,
            )
            .unwrap();
        let remote = remote_peer(media).await;
        let offer = local.create_offer(None).await.unwrap();
        local.set_local_description(offer.clone()).await.unwrap();
        remote.set_remote_description(offer).await.unwrap();
        let answer = remote.create_answer(None).await.unwrap();
        assert!(answer.sdp.contains("H264/90000"));
        assert!(!answer.sdp.contains("VP8/90000"));
        remote.set_local_description(answer.clone()).await.unwrap();
        let result = local.set_remote_description(answer).await;
        local.close().await.unwrap();
        remote.close().await.unwrap();
        result.expect("receive-only video must not try to bind a placeholder VP8 sender");
    }

    #[tokio::test]
    async fn closing_peer_releases_only_its_resources() {
        let (state, _renderer) = new_state(NetworkAccess::Allowed);
        for pc_id in [1, 2] {
            command(
                &state,
                Server::CreatePeerConnection {
                    pc_id,
                    configuration: CONFIG.to_owned().into(),
                },
            )
            .await;
            if pc_id == 1 {
                command(
                    &state,
                    Server::AddTransceiver {
                        pc_id,
                        transceiver_id: pc_id,
                        kind: "audio".to_owned().into(),
                        direction: "recvonly".to_owned().into(),
                    },
                )
                .await;
            }
            command(
                &state,
                Server::AddAudioTrack {
                    pc_id,
                    sender_id: pc_id,
                },
            )
            .await;
            command(
                &state,
                Server::AddAudioTrack {
                    pc_id,
                    sender_id: pc_id,
                },
            )
            .await;
            let pc = find_pc(&state, pc_id).await.unwrap();
            assert_eq!(
                pc.get_transceivers().await.len(),
                1,
                "attaching a track must reuse its transceiver"
            );
            command(
                &state,
                Server::AddDataChannel {
                    pc_id,
                    channel_id: pc_id,
                    label: "test".to_owned().into(),
                    ordered: true,
                    max_packet_life_time: None,
                    max_retransmits: None,
                    protocol: String::new().into(),
                    negotiated: false,
                    id: None,
                },
            )
            .await;
        }
        command(&state, Server::ClosePeerConnection { pc_id: 1 }).await;
        command(&state, Server::ClosePeerConnection { pc_id: 1 }).await;
        {
            let registry = state.registry.lock().await;
            assert!(!registry.pcs.contains_key(&1));
            assert!(!registry.senders.contains_key(&1));
            assert!(!registry.data_channels.contains_key(&1));
            assert!(registry.pcs.contains_key(&2));
            assert!(registry.senders.contains_key(&2));
            assert!(registry.data_channels.contains_key(&2));
        }
        command(&state, Server::ClosePeerConnection { pc_id: 2 }).await;
        assert!(state.registry.lock().await.channel_owners.is_empty());
        assert_eq!(
            Arc::strong_count(&state),
            1,
            "peer callbacks must not retain the service"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn received_video_reaches_the_renderer_as_whole_frames() {
        use crate::ipc::ClientMessage;
        use rtc::media::Sample;
        use rtc::peer_connection::configuration::media_engine::MIME_TYPE_VP8;

        // Larger than a packet, so that frames have to be put back together.
        fn frame(is_key_frame: bool, index: u8) -> Vec<u8> {
            let mut frame = vec![index; 3000];
            frame[0] = if is_key_frame { 0x10 } else { 0x11 };
            frame
        }

        let (state, renderer) = new_state(NetworkAccess::Allowed);
        command(
            &state,
            Server::CreatePeerConnection {
                pc_id: 1,
                configuration: CONFIG.to_owned().into(),
            },
        )
        .await;
        command(
            &state,
            Server::AddTransceiver {
                pc_id: 1,
                transceiver_id: 1,
                kind: "video".to_owned().into(),
                direction: "recvonly".to_owned().into(),
            },
        )
        .await;
        let local = find_pc(&state, 1).await.unwrap();

        let mut media = MediaEngine::default();
        media.register_default_codecs().unwrap();
        let remote = remote_peer(media).await;
        const SSRC: u32 = 1234;
        let vp8 = RTCRtpCodec {
            mime_type: MIME_TYPE_VP8.to_owned(),
            clock_rate: 90000,
            ..Default::default()
        };
        let track = Arc::new(
            TrackLocalStaticSample::new(
                std::time::Instant::now(),
                MediaStreamTrack::new(
                    "stream".to_owned(),
                    "video".to_owned(),
                    "video".to_owned(),
                    RtpCodecKind::Video,
                    vec![RTCRtpEncodingParameters {
                        rtp_coding_parameters: RTCRtpCodingParameters {
                            ssrc: Some(SSRC),
                            ..Default::default()
                        },
                        codec: vp8,
                        ..Default::default()
                    }],
                ),
            )
            .unwrap(),
        );
        let sender = remote.add_track(track.clone()).await.unwrap();

        // Each side's candidates travel in its description.
        let offer = local.create_offer(None).await.unwrap();
        local.set_local_description(offer).await.unwrap();
        remote
            .set_remote_description(local_description_with_candidates(&*local).await)
            .await
            .unwrap();
        let answer = remote.create_answer(None).await.unwrap();
        remote.set_local_description(answer).await.unwrap();
        local
            .set_remote_description(local_description_with_candidates(&remote).await)
            .await
            .unwrap();
        let payload_type = sender
            .get_parameters()
            .await
            .unwrap()
            .rtp_parameters
            .codecs
            .iter()
            .find(|codec| codec.rtp_codec.mime_type.eq_ignore_ascii_case(MIME_TYPE_VP8))
            .unwrap()
            .payload_type;

        let sender = tokio::spawn(async move {
            let mut index: u8 = 0;
            loop {
                let sample = Sample {
                    data: frame(index.is_multiple_of(5), index).into(),
                    duration: Duration::from_millis(33),
                    ..Sample::new(std::time::Instant::now())
                };
                let _ = track.write_sample(SSRC, payload_type, &sample, &[]).await;
                index = index.wrapping_add(1);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });

        let frames = tokio::time::timeout(
            Duration::from_secs(30),
            tokio::task::spawn_blocking(move || {
                let mut frames = Vec::new();
                while frames.len() < 6 {
                    if let Ok(ClientMessage::OnEncodedVideoFrame(frame)) = receive(&renderer) {
                        frames.push(frame);
                    }
                }
                frames
            }),
        )
        .await
        .expect("no video frames reached the renderer")
        .unwrap();
        sender.abort();
        local.close().await.unwrap();
        remote.close().await.unwrap();

        assert!(frames[0].is_key_frame, "the first frame must be decodable on its own");
        for (index, received) in frames.iter().enumerate() {
            assert_eq!(crate::ipc::to_string(received.codec.clone()), "VP8");
            assert_eq!(received.pc_id, 1);
            // The frames carry the index they were sent with, which says whether they were key frames.
            let sent_index = received.payload[1];
            assert_eq!(received.payload, frame(sent_index.is_multiple_of(5), sent_index));
            assert_eq!(received.is_key_frame, sent_index.is_multiple_of(5));
            if index > 0 {
                assert_eq!(sent_index, frames[index - 1].payload[1].wrapping_add(1));
                assert!(received.rtp_timestamp.wrapping_sub(frames[index - 1].rtp_timestamp) > 0);
            }
        }
    }
}
