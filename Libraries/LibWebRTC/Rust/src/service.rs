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
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot, watch};
use webrtc::data_channel::RTCDataChannel;
use webrtc::data_channel::data_channel_init::RTCDataChannelInit;
use webrtc::ice::candidate::CandidateType;
use webrtc::ice::url::{ProtoType, SchemeType, Url};
use webrtc::ice_transport::ice_connection_state::RTCIceConnectionState;
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::offer_answer_options::RTCOfferOptions;
use webrtc::peer_connection::policy::ice_transport_policy::RTCIceTransportPolicy;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::rtp_transceiver::rtp_codec::{RTCRtpCodecCapability, RTCRtpParameters};
use webrtc::rtp_transceiver::rtp_sender::RTCRtpSender;
use webrtc::stats::{ICECandidateStats, StatsReport, StatsReportType};
use webrtc::track::track_local::TrackLocal;
use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;

use crate::peer::{LocalNetwork, SenderFactory};
use crate::video::VideoCodec;
use crate::video_sender::NegotiatedVideoTrack;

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
    sender: Arc<webrtc::rtp_transceiver::rtp_sender::RTCRtpSender>,
    track: SenderTrack,
}

#[derive(Clone)]
enum SenderTrack {
    Audio(Arc<TrackLocalStaticSample>),
    Video(Arc<NegotiatedVideoTrack>),
}

#[derive(Default)]
struct Registry {
    // Every id the renderer has created a connection under and not closed yet, including those still waiting for
    // their host lookups, which aren't in pcs yet.
    pc_ids: HashSet<u64>,
    pcs: HashMap<u64, Arc<RTCPeerConnection>>,
    sender_factories: HashMap<u64, Arc<SenderFactory>>,
    explicit_transceivers: HashMap<u64, u64>,
    ice_connection_states: HashMap<u64, watch::Receiver<RTCIceConnectionState>>,
    // The connections whose transports the backend has been told to start.
    connections_with_started_transports: HashSet<u64>,
    data_channels: HashMap<u64, Arc<RTCDataChannel>>,
    senders: HashMap<u64, Sender>,
    // The track that each video transceiver sends through, whether or not the renderer has given it anything to
    // send, with the connection it belongs to.
    video_tracks: HashMap<u64, (u64, Arc<NegotiatedVideoTrack>)>,
    channel_owners: HashMap<u64, u64>,
    transceivers: HashMap<u64, (u64, Arc<webrtc::rtp_transceiver::RTCRtpTransceiver>)>,
    // Keyed by connection and receiver, and only kept while a request would still be held back.
    last_key_frame_requests: HashMap<(u64, u64), std::time::Instant>,
}

impl Registry {
    fn remove_data_channel(&mut self, channel_id: u64) -> Option<Arc<RTCDataChannel>> {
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
        }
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
            registry.data_channels.clear();
            registry.channel_owners.clear();
            registry.transceivers.clear();
            registry.sender_factories.clear();
            registry.explicit_transceivers.clear();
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

struct PeerConfiguration {
    configuration: RTCConfiguration,
    local_network: LocalNetwork,
}

fn parse_configuration(json: &str, network_access: NetworkAccess) -> Result<PeerConfiguration> {
    use webrtc::peer_connection::policy::bundle_policy::RTCBundlePolicy;
    let host: HostConfiguration = serde_json::from_str(json)?;
    let mut configuration = RTCConfiguration {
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
        ..Default::default()
    };
    let local_network = match (network_access, host.host_candidates) {
        // Relaying through no servers gathers no candidates, so ICE never enumerates interfaces or opens a socket.
        (NetworkAccess::Denied, _) => {
            configuration.ice_servers.clear();
            configuration.ice_transport_policy = RTCIceTransportPolicy::Relay;
            LocalNetwork::Unavailable
        }
        (NetworkAccess::Allowed, HostCandidates::Exposed) => LocalNetwork::Exposed,
        (NetworkAccess::Allowed, HostCandidates::Obfuscated) => LocalNetwork::Obfuscated,
    };
    Ok(PeerConfiguration {
        configuration,
        local_network,
    })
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
    fields.get(6) == Some(&"typ")
        && webrtc::ice::candidate::candidate_base::unmarshal_candidate(&fields.join(" ")).is_ok()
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

fn prepare_remote_sdp(sdp: &str) -> String {
    let is_direction = |line: &str| {
        matches!(
            line.trim_end(),
            "a=sendrecv" | "a=sendonly" | "a=recvonly" | "a=inactive"
        )
    };
    let session_direction = sdp
        .lines()
        .take_while(|line| !line.starts_with("m="))
        .find(|line| is_direction(line))
        .unwrap_or("a=sendrecv");
    let line_ending = if sdp.contains("\r\n") { "\r\n" } else { "\n" };
    let mut result = String::with_capacity(sdp.len());
    let mut section: Vec<&str> = Vec::new();

    let flush = |section: &mut Vec<&str>, result: &mut String| {
        let Some(media) = section.first().and_then(|line| line.trim_end().strip_prefix("m=")) else {
            result.extend(section.drain(..));
            return;
        };
        // NB: webrtc-rs splits on any whitespace, so this does too.
        let fields: Vec<&str> = media.split_whitespace().collect();
        if fields.len() < 4 || !fields[2].contains("RTP") {
            result.extend(section.drain(..));
            return;
        }
        let mapped: std::collections::HashSet<u8> = section
            .iter()
            .filter_map(|line| line.trim_end().strip_prefix("a=rtpmap:"))
            .filter_map(|rest| rest.split_whitespace().next()?.parse().ok())
            .collect();
        let mut formats = Vec::new();
        let mut mappings = String::new();
        for &format in &fields[3..] {
            if let Ok(payload_type) = format.parse::<u8>()
                && !mapped.contains(&payload_type)
            {
                let Some(encoding) = static_payload_type_encoding(payload_type) else {
                    continue;
                };
                mappings.push_str(&format!("a=rtpmap:{format} {encoding}{line_ending}"));
            }
            formats.push(format);
        }
        if !formats.is_empty() && formats.len() != fields.len() - 3 {
            result.push_str(&format!(
                "m={} {}{line_ending}",
                fields[..3].join(" "),
                formats.join(" ")
            ));
            result.extend(section.iter().skip(1).copied());
        } else {
            result.extend(section.iter().copied());
        }
        if !result.ends_with('\n') {
            result.push_str(line_ending);
        }
        result.push_str(&mappings);
        if !section.iter().any(|line| is_direction(line)) {
            result.push_str(session_direction);
            result.push_str(line_ending);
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
    configuration.configuration.ice_servers.iter().any(|server| {
        server
            .urls
            .iter()
            .any(|raw| Url::parse_url(raw).is_ok_and(|url| url.host.parse::<IpAddr>().is_err()))
    })
}

async fn create_peer_connection(state: &Arc<State>, pc_id: u64, configuration: PeerConfiguration) -> Result<()> {
    let PeerConfiguration {
        mut configuration,
        local_network,
    } = configuration;
    configuration.ice_servers = resolve_ice_servers(state, std::mem::take(&mut configuration.ice_servers)).await;
    let (pc, factory) = match SenderFactory::create_peer(local_network, configuration).await {
        Ok(peer) => peer,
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
    let ice_connection_state = wire_pc_events(state, pc_id, &pc);
    registry.ice_connection_states.insert(pc_id, ice_connection_state);
    registry.sender_factories.insert(pc_id, factory);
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
                registry.transceivers.retain(|_, (owner, _)| *owner != req.pc_id);
                let channels: Vec<_> = registry
                    .channel_owners
                    .iter()
                    .filter_map(|(id, owner)| (*owner == req.pc_id).then_some(*id))
                    .collect();
                for id in channels {
                    registry.channel_owners.remove(&id);
                    registry.data_channels.remove(&id);
                }
                registry.sender_factories.remove(&req.pc_id);
                registry.ice_connection_states.remove(&req.pc_id);
                registry.connections_with_started_transports.remove(&req.pc_id);
                registry.explicit_transceivers.retain(|_, owner| *owner != req.pc_id);
                registry.pc_ids.remove(&req.pc_id);
                registry.pcs.remove(&req.pc_id)
            };
            if let Some(pc) = pc {
                let _ = pc.close().await;
            }
        }
        Message::GetSenderSsrc(req) => {
            let transceiver = state.registry.lock().await.transceivers.get(&req.sender_id).cloned();
            let ssrc = if let Some((_, transceiver)) = transceiver {
                transceiver
                    .sender()
                    .await
                    .get_parameters()
                    .await
                    .encodings
                    .first()
                    .map_or(0, |encoding| encoding.ssrc)
            } else {
                0
            };
            Reply::new(reply_to).send(Server::GetSenderSsrcResponse { ssrc });
        }
        Message::GetStats(req) => {
            let reports = async {
                let pc = find_pc(state, req.pc_id)
                    .await
                    .ok_or_else(|| anyhow!("Unknown peer connection"))?;
                serialize_stats(pc.get_stats().await)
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
                Some(pc) => create_offer(&pc, req.ice_restart)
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
                transceivers: transceiver_states(state, req.pc_id).await,
                sdp_type: sdp_type.into(),
                sdp: sdp.into(),
                error,
            });
        }
        Message::CreateAnswer(req) => {
            let result = match find_pc(state, req.pc_id).await {
                Some(pc) => pc.create_answer(None).await.map_err(|error| error.to_string()),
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
                transceivers: transceiver_states(state, req.pc_id).await,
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
                let init = webrtc::ice_transport::ice_candidate::RTCIceCandidateInit {
                    candidate,
                    sdp_mid: to_optional_string(req.sdp_mid),
                    sdp_mline_index: req.sdp_mline_index.map(|v| v as u16),
                    username_fragment: to_optional_string(req.ufrag),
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
                use webrtc::rtp_transceiver::rtp_codec::RTPCodecType;
                use webrtc::rtp_transceiver::rtp_transceiver_direction::RTCRtpTransceiverDirection;
                let kind = match to_string(req.kind).as_str() {
                    "audio" => RTPCodecType::Audio,
                    "video" => RTPCodecType::Video,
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
                // A sender has to be created with what it sends through, even if it never sends: webrtc-rs can't
                // give one to a sender that was created without. For audio that is a placeholder Opus track. Video
                // has a track that takes its codec from the session, since one made for a codec would keep the
                // connection from accepting an answer that leaves the codec out.
                let init = webrtc::rtp_transceiver::RTCRtpTransceiverInit {
                    direction: RTCRtpTransceiverDirection::Sendrecv,
                    send_encodings: Vec::new(),
                };
                let transceiver = if kind == RTPCodecType::Video {
                    let track = new_video_track(state, req.pc_id, req.transceiver_id);
                    let transceiver = pc.add_transceiver_from_track(track.clone(), Some(init)).await?;
                    state
                        .registry
                        .lock()
                        .await
                        .video_tracks
                        .insert(req.transceiver_id, (req.pc_id, track));
                    transceiver
                } else {
                    pc.add_transceiver_from_kind(kind, Some(init)).await?
                };
                transceiver.set_direction(direction).await;
                let mut registry = state.registry.lock().await;
                registry.explicit_transceivers.insert(req.transceiver_id, req.pc_id);
                registry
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
                use webrtc::rtp_transceiver::rtp_transceiver_direction::RTCRtpTransceiverDirection as D;
                let direction = match to_string(req.direction).as_str() {
                    "sendrecv" => D::Sendrecv,
                    "sendonly" => D::Sendonly,
                    "recvonly" => D::Recvonly,
                    "inactive" => D::Inactive,
                    _ => return Err(anyhow!("Invalid transceiver direction")),
                };
                transceiver.set_direction(direction).await;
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
                // Reset preferences to recover the default codecs with their payload types and RTCP feedback.
                transceiver.set_codec_preferences(Vec::new()).await?;
                let available = transceiver.sender().await.get_parameters().await.rtp_parameters.codecs;
                // Expand the page's single RFC 4588 preference into an RTX entry beside each preferred codec.
                let is_retransmission = |mime_type: &str| mime_type.to_ascii_lowercase().ends_with("/rtx");
                let retransmission_for = |payload_type: u8| {
                    let apt = format!("apt={payload_type}");
                    available.iter().find(|candidate| {
                        is_retransmission(&candidate.capability.mime_type)
                            && same_format_parameters(&candidate.capability.sdp_fmtp_line, &apt)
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
                        let capability = &candidate.capability;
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
                transceiver.set_codec_preferences(preferred).await?;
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
            let pc = {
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
                let pc = registry.pcs.get(&req.pc_id).cloned();
                if pc.is_some() {
                    registry
                        .last_key_frame_requests
                        .insert((req.pc_id, req.receiver_id), now);
                }
                pc
            };
            if let Some(pc) = pc {
                send_picture_loss_indication(&pc, media_ssrc).await;
            }
        }
        Message::AddAudioTrack(req) => {
            use webrtc::api::media_engine::MIME_TYPE_OPUS;
            let capability = RTCRtpCodecCapability {
                mime_type: MIME_TYPE_OPUS.to_owned(),
                clock_rate: 48000,
                channels: 2,
                sdp_fmtp_line: String::new(),
                rtcp_feedback: vec![],
            };
            if let Some(ssrc) = add_audio_track(state, req.pc_id, req.sender_id, capability).await? {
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
            let removed = {
                let mut registry = state.registry.lock().await;
                registry.senders.remove(&req.sender_id)
            };
            // NB: A video sender keeps the track it sends through, which it couldn't be given again.
            if let Some(sender) = removed
                && matches!(sender.track, SenderTrack::Audio(_))
                && let Some(pc) = find_pc(state, req.pc_id).await
            {
                pc.remove_track(&sender.sender).await?;
            }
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
                    ordered: Some(req.ordered),
                    max_packet_life_time: req.max_packet_life_time,
                    max_retransmits: req.max_retransmits,
                    protocol: Some(to_string(req.protocol)),
                    // webrtc-rs encodes negotiated-ness via a Some(channel_id); host already
                    // enforced that `negotiated == true` requires `id` to be set.
                    negotiated: if req.negotiated { req.id } else { None },
                };
                match pc.create_data_channel(&to_string(req.label), Some(init)).await {
                    Ok(dc) => {
                        wire_data_channel_events(state, req.channel_id, &dc).await;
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
                && let Err(e) = dc.send_text(data).await
            {
                log::warn!("data_channel_send_text: {e}");
            }
        }
        Message::DataChannelSendBinary(req) => {
            if let Some(dc) = find_data_channel_with_room_for(state, req.channel_id, req.data.len()).await
                && let Err(e) = dc.send(&bytes::Bytes::from(req.data)).await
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

fn serialize_stats(report: StatsReport) -> Result<String> {
    let mut entries = serde_json::Map::with_capacity(report.reports.len());
    for (id, stats) in report.reports {
        let mut entry = match stats {
            StatsReportType::LocalCandidate(candidate) => serialize_candidate_stats(candidate, true)?,
            StatsReportType::RemoteCandidate(candidate) => {
                let address_is_signaled = candidate.candidate_type != CandidateType::PeerReflexive;
                serialize_candidate_stats(candidate, address_is_signaled)?
            }
            stats => serde_json::to_value(stats)?,
        };
        // webrtc-rs serializes epoch seconds; WebRTC DOM timestamps use milliseconds.
        if let Some(timestamp) = entry.get("timestamp").and_then(serde_json::Value::as_f64) {
            entry["timestamp"] = serde_json::json!(timestamp * 1000.0);
        }
        entries.insert(id, entry);
    }
    Ok(serde_json::to_string(&entries)?)
}

/// A peer-reflexive remote candidate's address is where the peer's connectivity checks came from, which the page may
/// never have seen. The peer may have hidden it behind an mDNS name, or the page may not have its candidates yet.
fn serialize_candidate_stats(mut candidate: ICECandidateStats, expose_address: bool) -> Result<serde_json::Value> {
    let address = std::mem::take(&mut candidate.ip);
    let mut entry = serde_json::to_value(candidate)?;
    if let Some(members) = entry.as_object_mut() {
        members.remove("ip");
        let address = if expose_address {
            serde_json::Value::String(address)
        } else {
            serde_json::Value::Null
        };
        members.insert("address".to_owned(), address);
    }
    Ok(entry)
}

/// Gives a peer connection a track for the renderer to write encoded audio to, on the transceiver that the renderer
/// knows the sender by if there is one already, and returns the SSRC the track is sent under. Returns nothing if the
/// sender already has its track, or the connection is gone.
async fn add_audio_track(
    state: &Arc<State>,
    pc_id: u64,
    sender_id: u64,
    capability: RTCRtpCodecCapability,
) -> Result<Option<u32>> {
    if !has_room_for_sender(state, sender_id).await? {
        return Ok(None);
    }
    let Some(pc) = find_pc(state, pc_id).await else {
        return Ok(None);
    };
    let track = Arc::new(TrackLocalStaticSample::new(
        capability,
        format!("audio-{sender_id}"),
        format!("ladybird-stream-{pc_id}"),
    ));
    let Some((rtp_sender, ssrc)) = attach_track(state, &pc, pc_id, sender_id, track.clone()).await? else {
        return Ok(None);
    };
    // Reading RTCP drives feedback/statistics interceptors and prevents feedback from accumulating behind an unread
    // sender stream.
    let feedback_sender = rtp_sender.clone();
    tokio::spawn(async move { while feedback_sender.read_rtcp().await.is_ok() {} });
    state.registry.lock().await.senders.insert(
        sender_id,
        Sender {
            pc_id,
            sender: rtp_sender,
            track: SenderTrack::Audio(track),
        },
    );
    log::info!("add_audio_track pc_id={pc_id} sender_id={sender_id} ssrc={ssrc}");
    Ok(Some(ssrc))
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
    let (track, rtp_sender, ssrc) = if let Some((track, transceiver)) = existing {
        track.set_sendable_codecs(sendable_codecs);
        let sender = transceiver.sender().await;
        let ssrc = start_sender(&sender, None).await;
        (track, sender, ssrc)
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
        let Some((rtp_sender, ssrc)) = attach_track(state, &pc, pc_id, sender_id, track.clone()).await? else {
            return Ok(None);
        };
        state
            .registry
            .lock()
            .await
            .video_tracks
            .insert(sender_id, (pc_id, track.clone()));
        (track, rtp_sender, ssrc)
    };
    // The track may have been bound before the renderer said what it can encode.
    rebind_video_track(&rtp_sender, &track).await;
    // Reading RTCP drives feedback/statistics interceptors and prevents feedback from accumulating behind an unread
    // sender stream. It is also how the receiving end asks for a key frame.
    if track.start_reading_feedback() {
        let feedback_sender = rtp_sender.clone();
        let writer = state.writer.clone();
        tokio::spawn(async move {
            let mut last_request: Option<std::time::Instant> = None;
            while let Ok((packets, _)) = feedback_sender.read_rtcp().await {
                if !packets.iter().any(|packet| asks_for_key_frame(packet.as_ref())) {
                    continue;
                }
                let now = std::time::Instant::now();
                if last_request.is_some_and(|last| now.duration_since(last) < MIN_KEY_FRAME_REQUEST_INTERVAL) {
                    continue;
                }
                last_request = Some(now);
                let _ = writer.post(Client::OnKeyFrameRequested { pc_id, sender_id });
            }
        });
    }
    state.registry.lock().await.senders.insert(
        sender_id,
        Sender {
            pc_id,
            sender: rtp_sender,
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

/// Makes the track a video sender sends through, which tells the renderer what to encode in.
fn new_video_track(state: &Arc<State>, pc_id: u64, sender_id: u64) -> Arc<NegotiatedVideoTrack> {
    let writer = state.writer.clone();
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
    ))
}

async fn attach_track(
    state: &Arc<State>,
    pc: &Arc<RTCPeerConnection>,
    pc_id: u64,
    sender_id: u64,
    track: Arc<dyn TrackLocal + Send + Sync>,
) -> Result<Option<(Arc<RTCRtpSender>, u32)>> {
    let existing = state.registry.lock().await.transceivers.get(&sender_id).cloned();
    let added = if let Some((owner, transceiver)) = existing {
        if owner != pc_id {
            return Err(anyhow!("Sender belongs to another peer"));
        }
        let sender = transceiver.sender().await;
        if sender.track().await.is_none() {
            let factory = state
                .registry
                .lock()
                .await
                .sender_factories
                .get(&pc_id)
                .cloned()
                .ok_or_else(|| anyhow!("Unknown peer connection"))?;
            let negotiated = sender.get_parameters().await.rtp_parameters;
            let replacement = factory.create_sender(&sender, track, &negotiated).await?;
            transceiver.set_sender(replacement.clone()).await;
            let ssrc = start_sender(&replacement, Some(negotiated)).await;
            return Ok(Some((replacement, ssrc)));
        }
        sender.replace_track(Some(track)).await.map(|()| sender)
    } else {
        pc.add_track(track).await
    };
    match added {
        Ok(sender) => {
            remember_transceiver_of(state, pc, pc_id, sender_id, &sender).await;
            let ssrc = start_sender(&sender, None).await;
            Ok(Some((sender, ssrc)))
        }
        Err(error) => {
            log::warn!("Attaching sender track failed: {error}");
            Ok(None)
        }
    }
}

/// Records the sender's transceiver under the sender ID known to the renderer.
async fn remember_transceiver_of(
    state: &Arc<State>,
    pc: &RTCPeerConnection,
    pc_id: u64,
    sender_id: u64,
    rtp_sender: &Arc<webrtc::rtp_transceiver::rtp_sender::RTCRtpSender>,
) {
    for transceiver in pc.get_transceivers().await {
        if Arc::ptr_eq(&transceiver.sender().await, rtp_sender) {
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

/// Binds a sender's track to the session, if it isn't yet, and returns the SSRC it sends under.
async fn start_sender(rtp_sender: &RTCRtpSender, negotiated: Option<RTCRtpParameters>) -> u32 {
    let mut params = rtp_sender.get_parameters().await;
    if let Some(negotiated) = negotiated {
        params.rtp_parameters = negotiated;
    }
    let ssrc = params.encodings.first().map(|e| e.ssrc).unwrap_or(0);
    // Negotiation can miss senders added after the initial offer/answer because their negotiated flag is not set in
    // time. Bind now to initialize the packetizer; otherwise write_sample silently does nothing. Already-started
    // senders are bound.
    match rtp_sender.send(&params).await {
        Ok(()) | Err(webrtc::Error::ErrRTPSenderSendAlreadyCalled) => {}
        Err(e) => log::warn!("rtp_sender.send (forcing bind): {e}"),
    }
    ssrc
}

/// Binds a video sender's track again if the codec it was bound in is no longer the one it should send in, as after
/// a description that changes the codecs of the session, or once the renderer has said which codecs it can encode.
async fn rebind_video_track(
    rtp_sender: &webrtc::rtp_transceiver::rtp_sender::RTCRtpSender,
    track: &Arc<NegotiatedVideoTrack>,
) {
    let negotiated = rtp_sender.get_parameters().await.rtp_parameters.codecs;
    if !track.is_bound_to_another_codec_than(&negotiated).await {
        return;
    }
    if let Err(error) = rtp_sender.replace_track(Some(track.clone())).await {
        log::warn!("binding a video sender to the session's codec failed: {error}");
    }
}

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
        rebind_video_track(&*transceiver.sender().await, &track).await;
    }
}

fn asks_for_key_frame(packet: &(dyn webrtc::rtcp::packet::Packet + Send + Sync)) -> bool {
    use webrtc::rtcp::payload_feedbacks::full_intra_request::FullIntraRequest;
    use webrtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
    let packet = packet.as_any();
    packet.is::<PictureLossIndication>() || packet.is::<FullIntraRequest>()
}

async fn write_encoded_frame(state: &Arc<State>, sender_id: u64, duration_micros: u32, payload: Vec<u8>) {
    use webrtc::media::Sample;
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
        ..Default::default()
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

async fn create_offer(pc: &RTCPeerConnection, ice_restart: bool) -> webrtc::error::Result<RTCSessionDescription> {
    let options = |ice_restart| {
        Some(RTCOfferOptions {
            ice_restart,
            ..Default::default()
        })
    };
    match pc.create_offer(options(ice_restart)).await {
        // A connection gets its ICE agent with its first offer or answer, and the agent starts out with new
        // credentials, which is all that an ICE restart asks for.
        Err(webrtc::Error::ErrICEAgentNotExist) if ice_restart => pc.create_offer(options(false)).await,
        result => result,
    }
}

async fn find_pc(state: &Arc<State>, pc_id: u64) -> Option<Arc<RTCPeerConnection>> {
    state.registry.lock().await.pcs.get(&pc_id).cloned()
}

async fn find_data_channel(state: &Arc<State>, channel_id: u64) -> Option<Arc<RTCDataChannel>> {
    state.registry.lock().await.data_channels.get(&channel_id).cloned()
}

/// Finds a channel that can take `length` more bytes. One that can't is closed, since the page is sending faster than
/// the peer accepts and its data would otherwise pile up here.
async fn find_data_channel_with_room_for(
    state: &Arc<State>,
    channel_id: u64,
    length: usize,
) -> Option<Arc<RTCDataChannel>> {
    let dc = find_data_channel(state, channel_id).await?;
    if dc.buffered_amount().await + length <= MAX_DATA_CHANNEL_BUFFERED_AMOUNT {
        return Some(dc);
    }
    fail_data_channel(state, channel_id, &dc, "Too much data is waiting to be sent").await;
    None
}

async fn fail_data_channel(state: &State, channel_id: u64, dc: &Arc<RTCDataChannel>, error: &str) {
    log::warn!("closing data channel {channel_id}: {error}");
    let _ = state.writer.post(Client::OnDataChannelError {
        channel_id,
        error: error.to_owned().into(),
    });
    state.registry.lock().await.remove_data_channel(channel_id);
    let _ = dc.close().await;
}

async fn wire_data_channel_events(state: &Arc<State>, channel_id: u64, dc: &Arc<RTCDataChannel>) {
    let writer = state.writer.clone();
    dc.on_open(Box::new(move || {
        let writer = writer.clone();
        Box::pin(async move {
            let _ = writer.post(Client::OnDataChannelOpen { channel_id });
        })
    }));

    let writer = state.writer.clone();
    let weak_state = Arc::downgrade(state);
    dc.on_close(Box::new(move || {
        let writer = writer.clone();
        let weak_state = weak_state.clone();
        Box::pin(async move {
            if let Some(state) = weak_state.upgrade() {
                state.registry.lock().await.remove_data_channel(channel_id);
            }
            let _ = writer.post(Client::OnDataChannelClosed { channel_id });
        })
    }));

    let writer = state.writer.clone();
    dc.on_error(Box::new(move |err| {
        let writer = writer.clone();
        Box::pin(async move {
            let _ = writer.post(Client::OnDataChannelError {
                channel_id,
                error: format!("{err}").into(),
            });
        })
    }));

    let writer = state.writer.clone();
    let weak_state = Arc::downgrade(state);
    let weak_dc = Arc::downgrade(dc);
    dc.on_message(Box::new(move |msg| {
        let writer = writer.clone();
        let weak_state = weak_state.clone();
        let weak_dc = weak_dc.clone();
        Box::pin(async move {
            if let Some(state) = weak_state.upgrade()
                && state.renderer_is_behind()
            {
                // Messages can't be dropped from a channel, so one that arrives faster than the renderer reads it is
                // closed instead. Closing waits for this handler, so it can't happen in here.
                if let Some(dc) = weak_dc.upgrade() {
                    tokio::spawn(async move {
                        fail_data_channel(
                            &state,
                            channel_id,
                            &dc,
                            "The page isn't keeping up with incoming messages",
                        )
                        .await;
                    });
                }
                return;
            }
            if msg.is_string {
                let text = String::from_utf8_lossy(&msg.data).into_owned();
                let _ = writer.post(Client::OnDataChannelMessageText {
                    channel_id,
                    data: text.into(),
                });
            } else {
                let _ = writer.post(Client::OnDataChannelMessageBinary {
                    channel_id,
                    data: msg.data.to_vec(),
                });
            }
        })
    }));

    let writer = state.writer.clone();
    dc.on_buffered_amount_low(Box::new(move || {
        let writer = writer.clone();
        Box::pin(async move {
            let _ = writer.post(Client::OnDataChannelBufferedAmountLow { channel_id });
        })
    }))
    .await;
}

/// The backend starts the transports in the background, and only stores the remote ICE credentials then. It takes an
/// offer that arrives earlier for an ICE restart, and would overwrite the credentials of an answer that does.
async fn wait_for_remote_ice_credentials(state: &Arc<State>, pc_id: u64, pc: &RTCPeerConnection) {
    if pc.current_remote_description().await.is_none() {
        return;
    }
    let ice_connection_state = {
        let registry = state.registry.lock().await;
        if !registry.connections_with_started_transports.contains(&pc_id) {
            return;
        }
        registry.ice_connection_states.get(&pc_id).cloned()
    };
    if let Some(mut ice_connection_state) = ice_connection_state {
        let _ = ice_connection_state
            .wait_for(|state| *state != RTCIceConnectionState::New)
            .await;
    }
}

/// The backend accepts such a description, but then can't start the transports.
fn has_empty_ice_credentials(description: &RTCSessionDescription) -> bool {
    description.unmarshal().is_ok_and(|parsed| {
        parsed
            .media_descriptions
            .iter()
            .flat_map(|media| &media.attributes)
            .chain(&parsed.attributes)
            .any(|attribute| {
                matches!(attribute.key.as_str(), "ice-ufrag" | "ice-pwd")
                    && attribute.value.as_deref().is_none_or(str::is_empty)
            })
    })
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
        prepare_remote_sdp(&remove_unusable_candidates(&sdp))
    };
    let extracted_candidates = if !is_local {
        extract_candidate_lines(&sdp)
    } else {
        Vec::new()
    };

    log_sdp_summary(pc_id, if is_local { "local" } else { sdp_type }, &sdp);
    let parsed = parse_session_description(sdp_type, sdp);
    let Some(desc) = parsed else {
        return Some("could not parse SDP".to_string());
    };
    if !is_local && has_empty_ice_credentials(&desc) {
        return Some("the ICE credentials are empty".to_string());
    }
    let result = if is_local {
        pc.set_local_description(desc).await
    } else {
        use webrtc::rtp_transceiver::rtp_transceiver_direction::RTCRtpTransceiverDirection as Direction;
        wait_for_remote_ice_credentials(state, pc_id, &pc).await;
        let unassociated: Vec<_> = if sdp_type == "offer" {
            let registry = state.registry.lock().await;
            registry
                .explicit_transceivers
                .iter()
                .filter(|(_, owner)| **owner == pc_id)
                .filter_map(|(id, _)| registry.transceivers.get(id))
                .filter(|(_, t)| t.mid().is_none())
                .map(|(_, t)| (t.clone(), t.direction()))
                .collect()
        } else {
            Vec::new()
        };
        // AD-HOC: Only addTrack() transceivers can be associated by an offer. The backend also considers those
        //         from addTransceiver() unless their direction is inactive.
        for (t, _) in &unassociated {
            t.set_direction(Direction::Inactive).await;
        }
        let starts_transports = pc.current_remote_description().await.is_none();
        let result = pc.set_remote_description(desc).await;
        if result.is_ok() && starts_transports {
            let mut registry = state.registry.lock().await;
            registry.connections_with_started_transports.insert(pc_id);
        }
        for (t, direction) in unassociated {
            t.set_direction(direction).await;
        }
        result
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
            None
        }
        Err(e) => Some(e.to_string()),
    }
}

/// Where each of the renderer's transceivers on a peer connection stands in the descriptions applied so far.
async fn transceiver_states(state: &Arc<State>, pc_id: u64) -> Vec<TransceiverState> {
    use webrtc::rtp_transceiver::rtp_transceiver_direction::RTCRtpTransceiverDirection;
    // A transceiver that a remote description made is given an id the first time a description is answered with, so
    // that the renderer hears where it stands before it hears of its track. NB: The renderer's own are known by now, as
    // its requests are handled in the order it made them.
    if let Some(pc) = find_pc(state, pc_id).await {
        let transceivers = pc.get_transceivers().await;
        let mut registry = state.registry.lock().await;
        let mut created = Vec::new();
        for transceiver in transceivers {
            let is_known = registry
                .transceivers
                .values()
                .any(|(owner, registered)| *owner == pc_id && Arc::ptr_eq(registered, &transceiver));
            if !is_known && registry.transceivers.len() < MAX_TRANSCEIVERS {
                let id = state.next_remote_transceiver_id.fetch_add(1, Ordering::Relaxed);
                created.push(transceiver.clone());
                registry.transceivers.insert(id, (pc_id, transceiver));
            }
        }
        drop(registry);
        for t in created {
            if t.direction() != RTCRtpTransceiverDirection::Recvonly {
                t.set_direction(RTCRtpTransceiverDirection::Recvonly).await;
            }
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
    transceivers
        .into_iter()
        .map(|(transceiver_id, transceiver)| TransceiverState {
            transceiver_id,
            mid: transceiver.mid().map(|mid| mid.as_str().into()),
        })
        .collect()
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

fn extract_candidate_lines(sdp: &str) -> Vec<webrtc::ice_transport::ice_candidate::RTCIceCandidateInit> {
    use webrtc::ice_transport::ice_candidate::RTCIceCandidateInit;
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
                    username_fragment: None,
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
    use webrtc::peer_connection::sdp::sdp_type::RTCSdpType;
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
            description.sdp_type = webrtc::peer_connection::sdp::sdp_type::RTCSdpType::Rollback;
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

fn wire_pc_events(
    state: &Arc<State>,
    pc_id: u64,
    pc: &Arc<RTCPeerConnection>,
) -> watch::Receiver<RTCIceConnectionState> {
    let writer = state.writer.clone();
    pc.on_peer_connection_state_change(Box::new(move |s| {
        let writer = writer.clone();
        Box::pin(async move {
            let _ = writer.post(Client::OnConnectionState {
                pc_id,
                state: format!("{s:?}").to_lowercase().into(),
            });
        })
    }));

    let writer = state.writer.clone();
    let (negotiated, negotiation) = watch::channel(());
    pc.on_signaling_state_change(Box::new(move |s| {
        if s == webrtc::peer_connection::signaling_state::RTCSignalingState::Stable {
            negotiated.send_replace(());
        }
        let writer = writer.clone();
        Box::pin(async move {
            let _ = writer.post(Client::OnSignalingState {
                pc_id,
                state: format!("{s:?}").to_lowercase().into(),
            });
        })
    }));

    let writer = state.writer.clone();
    let (ice_connection_state_sender, ice_connection_state) = watch::channel(RTCIceConnectionState::New);
    pc.on_ice_connection_state_change(Box::new(move |s| {
        ice_connection_state_sender.send_replace(s);
        let writer = writer.clone();
        Box::pin(async move {
            let _ = writer.post(Client::OnIceConnectionState {
                pc_id,
                state: format!("{s:?}").to_lowercase().into(),
            });
        })
    }));

    let writer = state.writer.clone();
    pc.on_ice_gathering_state_change(Box::new(move |s| {
        let writer = writer.clone();
        Box::pin(async move {
            let _ = writer.post(Client::OnIceGatheringState {
                pc_id,
                state: format!("{s:?}").to_lowercase().into(),
            });
        })
    }));

    let writer = state.writer.clone();
    pc.on_ice_candidate(Box::new(move |c| {
        let writer = writer.clone();
        Box::pin(async move {
            let event = match c.and_then(|c| c.to_json().ok()) {
                Some(json) => Client::OnIceCandidate {
                    pc_id,
                    candidate: Some(json.candidate.into()),
                    sdp_mid: json.sdp_mid.map(Into::into),
                    sdp_mline_index: json.sdp_mline_index.map(u32::from),
                },
                None => Client::OnIceCandidate {
                    pc_id,
                    candidate: None,
                    sdp_mid: None,
                    sdp_mline_index: None,
                },
            };
            let _ = writer.post(event);
        })
    }));

    let writer = state.writer.clone();
    pc.on_negotiation_needed(Box::new(move || {
        let writer = writer.clone();
        Box::pin(async move {
            let _ = writer.post(Client::OnNegotiationNeeded { pc_id });
        })
    }));

    let writer = state.writer.clone();
    let weak_state = Arc::downgrade(state);
    let weak_pc = Arc::downgrade(pc);
    pc.on_track(Box::new(move |track, receiver, transceiver| {
        let mut negotiation = negotiation.clone();
        negotiation.mark_changed();
        let writer = writer.clone();
        let weak_state = weak_state.clone();
        let weak_pc = weak_pc.clone();
        Box::pin(async move {
            // FIXME: hand out monotonic ids and forward audio data through LibMedia plumbing
            //        rather than using ssrc-derived ids.
            let receiver_id = u64::from(track.ssrc());
            // The host's id for this transceiver. One that a remote description made is given an id of its own here,
            // so that the host can tell it apart in the descriptions applied later. 0 if there was no room for it.
            let mut transceiver_id = 0;
            let mut received_audio_writer = None;
            if let Some(state) = weak_state.upgrade() {
                received_audio_writer = state.received_audio_writer.get().cloned();
                let mut registry = state.registry.lock().await;
                if let Some((id, _)) = registry
                    .transceivers
                    .iter()
                    .find(|(_, (owner, registered))| *owner == pc_id && Arc::ptr_eq(registered, &transceiver))
                {
                    transceiver_id = *id;
                } else if registry.transceivers.len() < MAX_TRANSCEIVERS {
                    transceiver_id = state.next_remote_transceiver_id.fetch_add(1, Ordering::Relaxed);
                    registry
                        .transceivers
                        .insert(transceiver_id, (pc_id, transceiver.clone()));
                }
            }
            tokio::spawn(async move {
                while receiver.read_rtcp().await.is_ok() {}
            });
            let kind = format!("{}", track.kind());
            let track_mid = transceiver.mid();
            let track_rid = track.rid().to_string();
            log::info!(
                "on_track pc_id={pc_id} transceiver_id={transceiver_id} kind={kind} ssrc={} pt={} id={} stream_id={} mid={:?} rid={}",
                track.ssrc(),
                track.payload_type(),
                track.id(),
                track.stream_id(),
                track_mid,
                track_rid,
            );
            let notifier = writer.clone();
            let mut on_packet = move || {
                if negotiation.has_changed().unwrap_or(false) {
                    negotiation.mark_unchanged();
                    let _ = notifier.post(Client::OnTrack { pc_id, receiver_id, transceiver_id, kind: kind.as_str().into() });
                }
            };
            if track.kind() == webrtc::rtp_transceiver::rtp_codec::RTPCodecType::Video {
                let writer = writer.clone();
                let weak_pc = weak_pc.clone();
                tokio::spawn(async move {
                    forward_video_track(pc_id, receiver_id, track, weak_pc, writer, on_packet).await;
                });
                return;
            }
            if track.kind() == webrtc::rtp_transceiver::rtp_codec::RTPCodecType::Audio {
                let writer = writer.clone();
                tokio::spawn(async move {
                    let parameters = track.params();
                    let extension_id = |uri: &str| parameters.header_extensions.iter().find(|ext| ext.uri == uri).and_then(|ext| u8::try_from(ext.id).ok());
                    let ssrc_level_id = extension_id("urn:ietf:params:rtp-hdrext:ssrc-audio-level");
                    let csrc_level_id = extension_id("urn:ietf:params:rtp-hdrext:csrc-audio-level");
                    let mut pkt_count: u64 = 0;
                    let mut ssrcs_seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
                    loop {
                        match track.read_rtp().await {
                            Ok((packet, _)) => {
                                let ssrc = packet.header.ssrc;
                                let new_ssrc = ssrcs_seen.insert(ssrc);
                                if new_ssrc || pkt_count < 5 || pkt_count.is_multiple_of(200) {
                                    log::info!(
                                        "rtp pc_id={pc_id} track_ssrc={} pkt_ssrc={ssrc} pt={} seq={} ts={} ext={} ext_ids={:?} payload_len={} count={}",
                                        track.ssrc(),
                                        packet.header.payload_type,
                                        packet.header.sequence_number,
                                        packet.header.timestamp,
                                        packet.header.extension,
                                        packet.header.extensions.iter().map(|e| e.id).collect::<Vec<_>>(),
                                        packet.payload.len(),
                                        pkt_count,
                                    );
                                }
                                pkt_count += 1;
                                if packet.payload.is_empty() {
                                    continue;
                                }
                                on_packet();
                                let Some(received_audio_writer) = &received_audio_writer else {
                                    continue;
                                };
                                // Late audio is useless, so it's dropped while the renderer catches up.
                                if received_audio_writer.pending_message_count() > MAX_PENDING_OUTGOING_MESSAGES {
                                    continue;
                                }
                                let _ = send(
                                    received_audio_writer,
                                    0,
                                    received_audio::PacketReceived {
                                        pc_id,
                                        receiver_id,
                                        ssrc,
                                        csrcs: packet.header.csrc.clone(),
                                        audio_level: ssrc_level_id.and_then(|id| packet.header.get_extension(id)).and_then(|data| data.first().map(|level| level & 0x7f)),
                                        csrc_levels: csrc_level_id.and_then(|id| packet.header.get_extension(id)).filter(|data| data.len() == packet.header.csrc.len()).map_or_else(Vec::new, |data| data.iter().map(|level| level & 0x7f).collect()),
                                        rtp_timestamp: packet.header.timestamp,
                                        sequence_number: packet.header.sequence_number,
                                        payload_type: packet.header.payload_type,
                                        payload: packet.payload.to_vec(),
                                    },
                                );
                            }
                            Err(e) => {
                                log::debug!("read_rtp ended pc_id={pc_id} track_ssrc={} after {pkt_count} pkts ssrcs={:?}: {e}", track.ssrc(), ssrcs_seen);
                                let _ = writer.post(Client::OnTrackEnded { pc_id, receiver_id });
                                break;
                            }
                        }
                    }
                });
            }
        })
    }));

    let state_for_dc = Arc::downgrade(state);
    pc.on_data_channel(Box::new(move |dc| {
        let state_for_dc = state_for_dc.clone();
        Box::pin(async move {
            let Some(state_for_dc) = state_for_dc.upgrade() else {
                return;
            };
            if state_for_dc.registry.lock().await.data_channels.len() >= MAX_DATA_CHANNELS {
                log::warn!("refusing a data channel from the remote peer: too many data channels");
                // Closing waits for this handler, so it can't happen in here.
                tokio::spawn(async move {
                    let _ = dc.close().await;
                });
                return;
            }
            let channel_id = state_for_dc.next_remote_channel_id.fetch_add(1, Ordering::Relaxed);

            // Snapshot channel parameters before registering callbacks (the `on_*`
            // closures move `dc` ownership into webrtc-rs internals).
            let label = dc.label().to_string();
            let protocol = dc.protocol().to_string();
            let ordered = dc.ordered();
            let max_packet_life_time = dc.max_packet_lifetime();
            let max_retransmits = dc.max_retransmits();
            let negotiated = dc.negotiated();
            let id = dc.id();

            let _ = state_for_dc.writer.post(Client::OnDataChannel {
                pc_id,
                channel_id,
                label: label.into(),
                ordered,
                max_packet_life_time,
                max_retransmits,
                protocol: protocol.into(),
                negotiated,
                id: Some(id),
            });

            wire_data_channel_events(&state_for_dc, channel_id, &dc).await;
            let mut registry = state_for_dc.registry.lock().await;
            registry.channel_owners.insert(channel_id, pc_id);
            registry.data_channels.insert(channel_id, dc);
        })
    }));
    ice_connection_state
}

/// Asks the sender of a received video track for a key frame.
async fn send_picture_loss_indication(pc: &RTCPeerConnection, media_ssrc: u32) {
    use webrtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
    let packet = PictureLossIndication {
        sender_ssrc: 0,
        media_ssrc,
    };
    if let Err(error) = pc.write_rtcp(&[Box::new(packet)]).await {
        log::debug!("sending a picture loss indication for ssrc={media_ssrc} failed: {error}");
    }
}

/// Reads a remote video track until it ends, sending the renderer every frame that it can decode.
async fn forward_video_track(
    pc_id: u64,
    receiver_id: u64,
    track: Arc<webrtc::track::track_remote::TrackRemote>,
    weak_pc: std::sync::Weak<RTCPeerConnection>,
    writer: SharedWriter,
    mut on_packet: impl FnMut(),
) {
    use crate::video::{FrameAssembler, VideoCodec};

    // Avoid overwhelming the sender with key frame requests during packet loss.
    const MINIMUM_KEY_FRAME_REQUEST_INTERVAL: Duration = Duration::from_millis(500);

    let mut assembler: Option<(u8, FrameAssembler)> = None;
    let mut unsupported_payload_type = None;
    let mut last_key_frame_request: Option<tokio::time::Instant> = None;
    loop {
        let packet = match track.read_rtp().await {
            Ok((packet, _)) => packet,
            Err(error) => {
                log::debug!("read_rtp ended pc_id={pc_id} track_ssrc={}: {error}", track.ssrc());
                let _ = writer.post(Client::OnTrackEnded { pc_id, receiver_id });
                return;
            }
        };
        // Padding shares the media payload type and consumes sequence numbers, so notify the assembler.
        // Before the first media packet, there is no sequence gap to account for.
        if packet.payload.is_empty() {
            if let Some((_, assembler)) = assembler.as_mut() {
                assembler.push(packet);
            }
            continue;
        }

        on_packet();
        let ssrc = packet.header.ssrc;
        let payload_type = packet.header.payload_type;
        if assembler
            .as_ref()
            .is_none_or(|(assembled_type, _)| *assembled_type != payload_type)
        {
            if unsupported_payload_type == Some(payload_type) {
                continue;
            }
            let mime_type = track.codec().capability.mime_type;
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
            let Some(pc) = weak_pc.upgrade() else {
                return;
            };
            last_key_frame_request = Some(tokio::time::Instant::now());
            send_picture_loss_indication(&pc, ssrc).await;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rtp_media_sections_inherit_the_session_direction_or_default_to_sendrecv() {
        let audio = "m=audio 9 RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\n";
        let video = "m=video 9 RTP/AVP 96\r\na=rtpmap:96 VP8/90000\r\na=recvonly\r\n";
        let data = "m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n";
        let session = "v=0\r\na=sendonly\r\n";
        assert_eq!(
            super::prepare_remote_sdp(&format!("{session}{audio}{video}{data}")),
            format!("{session}{audio}a=sendonly\r\n{video}{data}")
        );
        assert_eq!(
            super::prepare_remote_sdp(&format!("v=0\r\n{audio}")),
            format!("v=0\r\n{audio}a=sendrecv\r\n")
        );
    }

    #[test]
    fn static_payload_types_get_their_rtpmap_lines() {
        let sdp = "v=0\r\no=- 1 1 IN IP4 0.0.0.0\r\ns=-\r\nt=0 0\r\n\
                   m=audio 9 UDP/TLS/RTP/SAVPF 111 9 13 0\r\na=rtpmap:111 opus/48000/2\r\na=rtpmap:0 PCMU/8000\r\n\
                   m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=sctp-port:5000\r\n";
        let expected = "v=0\r\no=- 1 1 IN IP4 0.0.0.0\r\ns=-\r\nt=0 0\r\n\
                        m=audio 9 UDP/TLS/RTP/SAVPF 111 9 13 0\r\na=rtpmap:111 opus/48000/2\r\na=rtpmap:0 PCMU/8000\r\n\
                        a=rtpmap:9 G722/8000\r\na=rtpmap:13 CN/8000\r\na=sendrecv\r\n\
                        m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=sctp-port:5000\r\n";
        assert_eq!(super::prepare_remote_sdp(sdp), expected);
    }

    #[test]
    fn media_lines_are_split_on_any_whitespace() {
        let sdp = "v=0\r\nm=audio  9 UDP/TLS/RTP/SAVPF 111\t13\r\na=rtpmap:111 opus/48000/2\r\n";
        let expected = "v=0\r\nm=audio  9 UDP/TLS/RTP/SAVPF 111\t13\r\na=rtpmap:111 opus/48000/2\r\na=rtpmap:13 CN/8000\r\na=sendrecv\r\n";
        assert_eq!(super::prepare_remote_sdp(sdp), expected);
    }

    #[test]
    fn payload_types_are_mapped_by_their_numbers() {
        let sdp = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 0111 101\r\na=sendrecv\r\na=rtpmap:111 opus/48000/2\r\n";
        let expected = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 0111\r\na=sendrecv\r\na=rtpmap:111 opus/48000/2\r\n";
        assert_eq!(super::prepare_remote_sdp(sdp), expected);
    }

    #[test]
    fn an_sdp_with_every_rtpmap_line_is_unchanged() {
        let sdp = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111 101\r\na=sendrecv\r\na=rtpmap:111 opus/48000/2\r\na=rtpmap:101 telephone-event/8000\r\n";
        assert_eq!(super::prepare_remote_sdp(sdp), sdp);
    }

    use super::*;
    use libipc_rust::EndpointMessage;
    use webrtc::ice::network_type::NetworkType;
    use webrtc::stats::RTCStatsType;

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
        let PeerConfiguration {
            configuration: config,
            local_network,
        } = parse_configuration(r#"{"ice_servers":[{"urls":["turn:localhost:3478"],"username":"user","credential":"password"}],"ice_transport_policy":"relay","bundle_policy":"max-bundle","ice_candidate_pool_size":2,"host_candidates":"obfuscated"}"#, NetworkAccess::Allowed).unwrap();
        assert_eq!(local_network, LocalNetwork::Obfuscated);
        assert_eq!(config.ice_servers[0].urls, ["turn:localhost:3478"]);
        assert_eq!(config.ice_servers[0].username, "user");
        assert_eq!(config.ice_servers[0].credential, "password");
        assert_eq!(
            config.ice_transport_policy,
            webrtc::peer_connection::policy::ice_transport_policy::RTCIceTransportPolicy::Relay
        );
        assert_eq!(
            config.bundle_policy,
            webrtc::peer_connection::policy::bundle_policy::RTCBundlePolicy::MaxBundle
        );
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
            parsed.configuration.ice_servers[0].urls,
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
        assert!(parsed.configuration.ice_servers.is_empty());
        assert_eq!(parsed.configuration.ice_transport_policy, RTCIceTransportPolicy::Relay);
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

    fn candidate_stats(stats_type: RTCStatsType, candidate_type: CandidateType, ip: &str) -> ICECandidateStats {
        ICECandidateStats {
            timestamp: tokio::time::Instant::now(),
            stats_type,
            id: String::new(),
            candidate_type,
            deleted: false,
            ip: ip.to_owned(),
            network_type: NetworkType::Udp4,
            port: 9,
            priority: 0,
            relay_protocol: String::new(),
            url: String::new(),
        }
    }

    #[test]
    fn peer_reflexive_remote_candidates_hide_their_address() {
        let local = candidate_stats(RTCStatsType::LocalCandidate, CandidateType::Host, "local-host.local");
        let signaled = candidate_stats(RTCStatsType::RemoteCandidate, CandidateType::Host, "remote-host.local");
        let learned = candidate_stats(RTCStatsType::RemoteCandidate, CandidateType::PeerReflexive, "192.0.2.1");
        let report = StatsReport {
            reports: HashMap::from([
                ("local".to_owned(), StatsReportType::LocalCandidate(local)),
                ("signaled".to_owned(), StatsReportType::RemoteCandidate(signaled)),
                ("learned".to_owned(), StatsReportType::RemoteCandidate(learned)),
            ]),
        };
        let serialized = serialize_stats(report).unwrap();
        assert!(!serialized.contains("192.0.2.1"));
        assert!(!serialized.contains("\"ip\""));
        let entries: serde_json::Value = serde_json::from_str(&serialized).unwrap();
        assert_eq!(entries["local"]["address"], "local-host.local");
        assert_eq!(entries["signaled"]["address"], "remote-host.local");
        assert_eq!(entries["learned"].get("address"), Some(&serde_json::Value::Null));
    }

    #[test]
    fn rollback_has_the_correct_type() {
        let description = parse_session_description("rollback", String::new()).unwrap();
        assert_eq!(
            description.sdp_type,
            webrtc::peer_connection::sdp::sdp_type::RTCSdpType::Rollback
        );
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

    #[tokio::test(flavor = "multi_thread")]
    async fn a_track_added_to_an_offered_transceiver_sends_the_negotiated_mid() {
        use webrtc::api::media_engine::MIME_TYPE_OPUS;
        use webrtc::media::Sample;
        use webrtc::rtp_transceiver::rtp_codec::RTPCodecType;
        use webrtc::rtp_transceiver::rtp_transceiver_direction::RTCRtpTransceiverDirection;

        let (state, _renderer) = new_state(NetworkAccess::Allowed);
        command(
            &state,
            Server::CreatePeerConnection {
                pc_id: 1,
                configuration: CONFIG.to_owned().into(),
            },
        )
        .await;
        let local = find_pc(&state, 1).await.unwrap();
        let remote = crate::peer::build_default_api()
            .unwrap()
            .new_peer_connection(RTCConfiguration::default())
            .await
            .unwrap();
        remote
            .add_transceiver_from_kind(RTPCodecType::Audio, None)
            .await
            .unwrap();
        let (sent_mid, mut received_mid) = tokio::sync::mpsc::unbounded_channel();
        remote.on_track(Box::new(move |track, _, transceiver| {
            let sent_mid = sent_mid.clone();
            Box::pin(async move {
                let (packet, _) = track.read_rtp().await.unwrap();
                let _ = sent_mid.send((packet.header.get_extension(9), transceiver.mid()));
            })
        }));

        let offer = remote.create_offer(None).await.unwrap();
        let mut gathered = remote.gathering_complete_promise().await;
        remote.set_local_description(offer).await.unwrap();
        let _ = gathered.recv().await;
        let offer = remote.local_description().await.unwrap().sdp;
        // Any number but the first one shows that the sender uses the one from the offer.
        let renumbered = offer.replace(
            "a=extmap:1 urn:ietf:params:rtp-hdrext:sdes:mid",
            "a=extmap:9 urn:ietf:params:rtp-hdrext:sdes:mid",
        );
        assert_ne!(offer, renumbered);
        assert_eq!(apply_description(&state, 1, "offer", renumbered, false).await, None);

        let transceiver_id = transceiver_states(&state, 1).await[0].transceiver_id;
        let transceiver = state.registry.lock().await.transceivers[&transceiver_id].1.clone();
        transceiver.set_direction(RTCRtpTransceiverDirection::Sendrecv).await;
        let opus = RTCRtpCodecCapability {
            mime_type: MIME_TYPE_OPUS.to_owned(),
            clock_rate: 48000,
            channels: 2,
            ..Default::default()
        };
        assert!(
            add_audio_track(&state, 1, transceiver_id, opus)
                .await
                .unwrap()
                .is_some()
        );
        let track = state.registry.lock().await.senders[&transceiver_id].track.clone();
        let SenderTrack::Audio(track) = track else {
            panic!("the sender has no audio track");
        };

        let answer = local.create_answer(None).await.unwrap();
        let mut gathered = local.gathering_complete_promise().await;
        local.set_local_description(answer).await.unwrap();
        let _ = gathered.recv().await;
        remote
            .set_remote_description(local.local_description().await.unwrap())
            .await
            .unwrap();

        let (extension, mid) = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let sample = Sample {
                    data: vec![0xf8, 0xff, 0xfe].into(),
                    duration: Duration::from_millis(20),
                    ..Default::default()
                };
                track.write_sample(&sample).await.unwrap();
                tokio::select! {
                    received = received_mid.recv() => break received.unwrap(),
                    () = tokio::time::sleep(Duration::from_millis(20)) => {}
                }
            }
        })
        .await
        .expect("no packet arrived");
        assert_eq!(extension.as_deref(), Some(mid.unwrap().as_bytes()));

        local.close().await.unwrap();
        remote.close().await.unwrap();
    }

    #[tokio::test]
    async fn an_offer_right_after_the_first_negotiation_does_not_restart_ice() {
        use webrtc::rtp_transceiver::rtp_codec::RTPCodecType;

        fn ice_ufrag(sdp: &str) -> String {
            let line = sdp.lines().find(|line| line.starts_with("a=ice-ufrag:"));
            line.unwrap().to_owned()
        }

        let (state, _renderer) = new_state(NetworkAccess::Allowed);
        command(
            &state,
            Server::CreatePeerConnection {
                pc_id: 1,
                configuration: CONFIG.to_owned().into(),
            },
        )
        .await;
        let local = find_pc(&state, 1).await.unwrap();

        // The backend runs this handler and the start of the transports one after the other.
        let (entered_sender, mut entered) = tokio::sync::mpsc::unbounded_channel();
        let (release, released) = watch::channel(false);
        local.on_negotiation_needed(Box::new(move || {
            let _ = entered_sender.send(());
            let mut released = released.clone();
            Box::pin(async move {
                let _ = released.wait_for(|released| *released).await;
            })
        }));
        local
            .add_transceiver_from_kind(RTPCodecType::Audio, None)
            .await
            .unwrap();
        entered.recv().await.unwrap();

        let remote = crate::peer::build_default_api()
            .unwrap()
            .new_peer_connection(RTCConfiguration::default())
            .await
            .unwrap();
        remote
            .add_transceiver_from_kind(RTPCodecType::Audio, None)
            .await
            .unwrap();
        let offer = remote.create_offer(None).await.unwrap();
        let mut gathered = remote.gathering_complete_promise().await;
        remote.set_local_description(offer).await.unwrap();
        let _ = gathered.recv().await;
        let offer = remote.local_description().await.unwrap().sdp;
        assert_eq!(apply_description(&state, 1, "offer", offer, false).await, None);
        let answer = local.create_answer(None).await.unwrap();
        let first_ufrag = ice_ufrag(&answer.sdp);
        let mut gathered = local.gathering_complete_promise().await;
        local.set_local_description(answer).await.unwrap();
        let _ = gathered.recv().await;
        remote
            .set_remote_description(local.local_description().await.unwrap())
            .await
            .unwrap();

        let offer = remote.create_offer(None).await.unwrap();
        remote.set_local_description(offer).await.unwrap();
        let offer = remote.local_description().await.unwrap().sdp;
        let second = apply_description(&state, 1, "offer", offer, false);
        let release_later = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            release.send_replace(true);
        };
        let (error, ()) = tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(second, release_later) })
            .await
            .expect("the second offer was never applied");
        assert_eq!(error, None);
        let answer = local.create_answer(None).await.unwrap();
        assert_eq!(ice_ufrag(&answer.sdp), first_ufrag);

        local.close().await.unwrap();
        remote.close().await.unwrap();
    }

    #[tokio::test]
    async fn empty_ice_credentials_are_rejected() {
        use webrtc::rtp_transceiver::rtp_codec::RTPCodecType;

        let (state, _renderer) = new_state(NetworkAccess::Allowed);
        command(
            &state,
            Server::CreatePeerConnection {
                pc_id: 1,
                configuration: CONFIG.to_owned().into(),
            },
        )
        .await;
        let remote = crate::peer::build_default_api()
            .unwrap()
            .new_peer_connection(RTCConfiguration::default())
            .await
            .unwrap();
        remote
            .add_transceiver_from_kind(RTPCodecType::Audio, None)
            .await
            .unwrap();
        let offer = remote.create_offer(None).await.unwrap().sdp;

        for (name, replacement) in [
            ("a=ice-ufrag:", "a=ice-ufrag:"),
            ("a=ice-pwd:", "a=ice-pwd:"),
            ("a=ice-ufrag:", "a= ice-ufrag: "),
        ] {
            let offer: String = offer
                .lines()
                .map(|line| if line.starts_with(name) { replacement } else { line })
                .flat_map(|line| [line, "\r\n"])
                .collect();
            assert!(apply_description(&state, 1, "offer", offer, false).await.is_some());
        }
        assert_eq!(apply_description(&state, 1, "offer", offer, false).await, None);

        find_pc(&state, 1).await.unwrap().close().await.unwrap();
        remote.close().await.unwrap();
    }

    #[tokio::test]
    async fn receive_only_video_accepts_h264_only_answer() {
        use webrtc::api::{APIBuilder, media_engine::MediaEngine};
        use webrtc::rtp_transceiver::rtp_codec::{RTCRtpCodecCapability, RTCRtpCodecParameters, RTPCodecType};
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
                    capability: RTCRtpCodecCapability {
                        mime_type: "video/H264".to_owned(),
                        clock_rate: 90000,
                        sdp_fmtp_line: "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f"
                            .to_owned(),
                        ..Default::default()
                    },
                    payload_type: 102,
                    ..Default::default()
                },
                RTPCodecType::Video,
            )
            .unwrap();
        let remote = APIBuilder::new()
            .with_media_engine(media)
            .build()
            .new_peer_connection(RTCConfiguration::default())
            .await
            .unwrap();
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
    async fn resumed_video_is_reported_before_the_frame_is_complete() {
        use crate::ipc::ClientMessage;
        use webrtc::api::media_engine::MIME_TYPE_VP8;
        use webrtc::rtp::packet::Packet;
        use webrtc::rtp_transceiver::rtp_codec::RTCRtpCodecCapability;
        use webrtc::rtp_transceiver::rtp_transceiver_direction::RTCRtpTransceiverDirection as Direction;
        use webrtc::track::track_local::TrackLocalWriter;
        use webrtc::track::track_local::track_local_static_rtp::TrackLocalStaticRTP;

        let (state, renderer) = new_state(NetworkAccess::Allowed);
        command(
            &state,
            Server::CreatePeerConnection {
                pc_id: 1,
                configuration: CONFIG.to_owned().into(),
            },
        )
        .await;
        let local = find_pc(&state, 1).await.unwrap();
        let remote = crate::peer::build_default_api()
            .unwrap()
            .new_peer_connection(RTCConfiguration::default())
            .await
            .unwrap();
        let track = Arc::new(TrackLocalStaticRTP::new(
            RTCRtpCodecCapability {
                mime_type: MIME_TYPE_VP8.into(),
                clock_rate: 90000,
                ..Default::default()
            },
            "video".into(),
            "stream".into(),
        ));
        remote.add_track(track.clone()).await.unwrap();
        let sender = remote.get_transceivers().await.remove(0);
        let mut sequence = 0;
        let mut first_source = None;
        let mut renderer = renderer;
        for direction in [Direction::Sendonly, Direction::Inactive, Direction::Sendonly] {
            sender.set_direction(direction).await;
            let mut gathered = remote.gathering_complete_promise().await;
            remote
                .set_local_description(remote.create_offer(None).await.unwrap())
                .await
                .unwrap();
            let _ = gathered.recv().await;
            local
                .set_remote_description(remote.local_description().await.unwrap())
                .await
                .unwrap();
            let mut gathered = local.gathering_complete_promise().await;
            local
                .set_local_description(local.create_answer(None).await.unwrap())
                .await
                .unwrap();
            let _ = gathered.recv().await;
            remote
                .set_remote_description(local.local_description().await.unwrap())
                .await
                .unwrap();
            if direction == Direction::Inactive {
                continue;
            }
            let (notify, mut notification) = oneshot::channel();
            std::thread::spawn(move || {
                loop {
                    match receive(&renderer) {
                        Ok(ClientMessage::OnTrack(message)) => {
                            let _ = notify.send((renderer, message.receiver_id));
                            break;
                        }
                        Ok(ClientMessage::OnEncodedVideoFrame(_)) => panic!("no packet completed a frame"),
                        _ => {}
                    }
                }
            });
            let result = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let mut packet = Packet::default();
                    packet.header.version = 2;
                    packet.header.sequence_number = sequence;
                    packet.header.timestamp = 3000;
                    packet.payload = vec![0x10, 0x11, 0, 0].into();
                    track.write_rtp(&packet).await.unwrap();
                    sequence += 1;
                    tokio::select! {
                        result = &mut notification => break result.unwrap(),
                        () = tokio::time::sleep(Duration::from_millis(30)) => {}
                    }
                }
            })
            .await
            .expect("no notification for a partial frame");
            renderer = result.0;
            assert_eq!(*first_source.get_or_insert(result.1), result.1);
        }
        local.close().await.unwrap();
        remote.close().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn received_video_reaches_the_renderer_as_whole_frames() {
        use crate::ipc::ClientMessage;
        use webrtc::api::media_engine::MIME_TYPE_VP8;
        use webrtc::media::Sample;
        use webrtc::rtp_transceiver::rtp_codec::RTCRtpCodecCapability;
        use webrtc::track::track_local::TrackLocal;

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

        let remote = crate::peer::build_default_api()
            .unwrap()
            .new_peer_connection(RTCConfiguration::default())
            .await
            .unwrap();
        let track = Arc::new(TrackLocalStaticSample::new(
            RTCRtpCodecCapability {
                mime_type: MIME_TYPE_VP8.to_owned(),
                clock_rate: 90000,
                ..Default::default()
            },
            "video".to_owned(),
            "stream".to_owned(),
        ));
        remote
            .add_track(Arc::clone(&track) as Arc<dyn TrackLocal + Send + Sync>)
            .await
            .unwrap();

        // Each side's candidates travel in its description.
        let offer = local.create_offer(None).await.unwrap();
        let mut gathered = local.gathering_complete_promise().await;
        local.set_local_description(offer).await.unwrap();
        let _ = gathered.recv().await;
        remote
            .set_remote_description(local.local_description().await.unwrap())
            .await
            .unwrap();
        let answer = remote.create_answer(None).await.unwrap();
        let mut gathered = remote.gathering_complete_promise().await;
        remote.set_local_description(answer).await.unwrap();
        let _ = gathered.recv().await;
        local
            .set_remote_description(remote.local_description().await.unwrap())
            .await
            .unwrap();

        let sender = tokio::spawn(async move {
            let mut index: u8 = 0;
            loop {
                let sample = Sample {
                    data: frame(index.is_multiple_of(5), index).into(),
                    duration: Duration::from_millis(33),
                    ..Default::default()
                };
                let _ = track.write_sample(&sample).await;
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
