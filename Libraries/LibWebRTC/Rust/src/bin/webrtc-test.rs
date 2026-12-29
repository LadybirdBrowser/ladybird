/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! webrtc-test: smoke tests for the WebRTC stack.
//!
//! Modes:
//!   (no args)        - in-process two-peer test: offerer streams 440Hz sine
//!                      to answerer, played through default output device
//!   --role offerer   - read answer from stdin, write offer to stdout, stream
//!                      sine
//!   --role answerer  - read offer from stdin, write answer to stdout, play
//!                      received audio
//!
//! For interop with pion: copy our base64 SDP into pion's example and back.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use tokio::sync::{mpsc, watch};

use ladybird_webrtc::ipc::{self, server as Server};
use ladybird_webrtc::media::{OpusTrack, play_track, push_sine_to_track};
use ladybird_webrtc::peer::{LocalNetwork, SharedPeerConnection, new_peer_connection};
use ladybird_webrtc::{service, signal};
use libipc_rust::EndpointMessage;
use libipc_rust::wire::{Decode, Decoder, decode_message_header};
use rtc::rtp_transceiver::rtp_sender::RtpCodecKind;
use rtc::rtp_transceiver::{RTCRtpTransceiverDirection, RTCRtpTransceiverInit};
use webrtc::media_stream::track_remote::TrackRemote;
use webrtc::peer_connection::{
    PeerConnectionEventHandler, RTCConfiguration, RTCIceGatheringState, RTCPeerConnectionState,
};

/// Reports connection state and ICE gathering completion, and plays incoming media.
struct ToolEvents {
    who: &'static str,
    states: mpsc::UnboundedSender<(&'static str, RTCPeerConnectionState)>,
    gathered: watch::Sender<bool>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for ToolEvents {
    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        let _ = self.states.send((self.who, state));
    }

    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            let _ = self.gathered.send(true);
        }
    }

    async fn on_track(&self, track: Arc<dyn TrackRemote>) {
        let who = self.who;
        tokio::spawn(async move {
            log::info!(
                "[{who}] track: kind={} ssrcs={:?}",
                track.kind().await,
                track.ssrcs().await
            );
            if let Err(e) = play_track(track) {
                log::warn!("play_track: {e:?}");
            }
        });
    }
}

struct ToolPeer {
    pc: SharedPeerConnection,
    gathered: watch::Receiver<bool>,
}

async fn new_tool_peer(
    who: &'static str,
    states: mpsc::UnboundedSender<(&'static str, RTCPeerConnectionState)>,
) -> Result<ToolPeer> {
    let (gathered_sender, gathered) = watch::channel(false);
    let handler = Arc::new(ToolEvents {
        who,
        states,
        gathered: gathered_sender,
    });
    let pc = new_peer_connection(LocalNetwork::Exposed, RTCConfiguration::default(), handler).await?;
    Ok(ToolPeer { pc, gathered })
}

#[derive(Debug)]
enum Mode {
    InProcess,
    Offerer,
    Answerer,
    IpcLoopback,
}

fn parse_mode() -> Result<Mode> {
    let mut args = std::env::args().skip(1);
    let mut role: Option<String> = None;
    let mut ipc_loopback = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--role" => role = args.next(),
            "--ipc-loopback" => ipc_loopback = true,
            "-h" | "--help" => {
                println!(
                    "usage: webrtc-test [--role offerer|answerer | --ipc-loopback]\n  no flag → in-process two-peer test"
                );
                std::process::exit(0);
            }
            other => bail!("unknown arg: {other}"),
        }
    }
    if ipc_loopback {
        return Ok(Mode::IpcLoopback);
    }
    Ok(match role.as_deref() {
        None => Mode::InProcess,
        Some("offerer") => Mode::Offerer,
        Some("answerer") => Mode::Answerer,
        Some(other) => bail!("unknown role: {other}"),
    })
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .target(env_logger::Target::Stderr)
        .init();
    match parse_mode()? {
        Mode::InProcess => run_in_process().await,
        Mode::Offerer => run_offerer().await,
        Mode::Answerer => run_answerer().await,
        Mode::IpcLoopback => run_ipc_loopback().await,
    }
}

async fn run_ipc_loopback() -> Result<()> {
    let (client, server) = ipc::create_paired_transports()?;
    tokio::spawn(async move {
        if let Err(e) = service::run(server, service::NetworkAccess::Allowed).await {
            log::warn!("service: {e:?}");
        }
    });

    log::info!("→ InitTransport");
    ipc::send(
        &client,
        1,
        Server::InitTransport {
            peer_pid: std::process::id() as i32,
        },
    )?;
    let resp: Server::InitTransportResponse = read_msg(&client, 1)?;
    log::info!("← InitTransportResponse peer_pid={}", resp.peer_pid);
    assert!(resp.peer_pid > 0);

    log::info!("→ CreatePeerConnection pc_id=1");
    ipc::send(
        &client,
        2,
        Server::CreatePeerConnection {
            pc_id: 1,
            configuration: r#"{"ice_servers":[],"ice_transport_policy":"all","bundle_policy":"balanced","ice_candidate_pool_size":0,"host_candidates":"exposed"}"#.into(),
        },
    )?;
    let resp: Server::CreatePeerConnectionResponse = read_msg(&client, 2)?;
    let error = ipc::to_string(resp.error);
    log::info!("← CreatePeerConnectionResponse error={error:?}");
    assert!(error.is_empty());

    // Exercise offer creation without transceivers.
    log::info!("→ CreateOffer pc_id=1");
    ipc::send(
        &client,
        3,
        Server::CreateOffer {
            pc_id: 1,
            ice_restart: false,
        },
    )?;
    let resp: Server::CreateOfferResponse = read_msg(&client, 3)?;
    let sdp_type = ipc::to_string(resp.sdp_type);
    log::info!(
        "← CreateOfferResponse ok={} sdp_type={} sdp_len={}",
        resp.error.is_none(),
        sdp_type,
        resp.sdp.as_bytes().len()
    );
    assert!(resp.error.is_none());
    assert_eq!(sdp_type, "offer");

    // ClosePeerConnection has no response.
    log::info!("→ ClosePeerConnection pc_id=1");
    ipc::send(&client, 0, Server::ClosePeerConnection { pc_id: 1 })?;

    // Drain any state-change events the server emits before tearing down.
    tokio::time::sleep(Duration::from_millis(200)).await;
    log::info!("ipc loopback OK");
    Ok(())
}

fn read_msg<M: EndpointMessage + Decode>(socket: &ipc::Transport, request_id: u64) -> Result<M> {
    loop {
        let Some(message) = socket.receive() else {
            anyhow::bail!("peer disconnected before response");
        };
        let (bytes, attachments) = message.into_parts();
        let mut decoder = Decoder::new(bytes.as_ref(), attachments);
        let (magic, id) = decode_message_header(&mut decoder).map_err(|error| anyhow::anyhow!("{error:?}"))?;
        if magic == M::ENDPOINT_MAGIC && id == M::MESSAGE_ID {
            assert_eq!(
                libipc_rust::MessageHeader::read(bytes.as_ref()).unwrap().request_id,
                request_id
            );
            return decoder.decode().map_err(|error| anyhow::anyhow!("{error:?}"));
        }
    }
}

async fn wait_for_gathering(peer: &mut ToolPeer) {
    let _ = peer.gathered.wait_for(|gathered| *gathered).await;
}

async fn wait_until_connected(
    rx: &mut mpsc::UnboundedReceiver<(&'static str, RTCPeerConnectionState)>,
    expected: &[&'static str],
) -> Result<()> {
    let mut connected: Vec<&'static str> = Vec::new();
    while connected.len() < expected.len() {
        let Some((who, state)) = rx.recv().await else {
            bail!("state channel closed before all peers connected");
        };
        log::info!("[{who}] {state:?}");
        match state {
            RTCPeerConnectionState::Connected => {
                if expected.contains(&who) && !connected.contains(&who) {
                    connected.push(who);
                }
            }
            RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed => {
                bail!("peer {who} reached terminal state {state:?}");
            }
            _ => {}
        }
    }
    Ok(())
}

async fn run_in_process() -> Result<()> {
    let (state_tx, mut state_rx) = mpsc::unbounded_channel();
    let mut offerer = new_tool_peer("offerer", state_tx.clone()).await?;
    let mut answerer = new_tool_peer("answerer", state_tx).await?;

    let local_track = Arc::new(OpusTrack::new("ladybird-mic")?);
    offerer.pc.add_track(local_track.track.clone()).await?;

    let offer = offerer.pc.create_offer(None).await?;
    offerer.pc.set_local_description(offer).await?;
    wait_for_gathering(&mut offerer).await;
    let local_offer = offerer.pc.local_description().await.expect("offerer ldesc");

    answerer.pc.set_remote_description(local_offer).await?;
    let answer = answerer.pc.create_answer(None).await?;
    answerer.pc.set_local_description(answer).await?;
    wait_for_gathering(&mut answerer).await;
    let local_answer = answerer.pc.local_description().await.expect("answerer ldesc");

    offerer.pc.set_remote_description(local_answer).await?;

    wait_until_connected(&mut state_rx, &["offerer", "answerer"]).await?;
    log::info!("both peers connected — pushing 440Hz sine for 10s");
    push_sine_to_track(local_track, 440.0)?;
    tokio::time::sleep(Duration::from_secs(10)).await;

    log::info!("shutting down");
    offerer.pc.close().await?;
    answerer.pc.close().await?;
    Ok(())
}

async fn run_offerer() -> Result<()> {
    let (state_tx, mut state_rx) = mpsc::unbounded_channel();
    let mut peer = new_tool_peer("offerer", state_tx).await?;

    let local_track = Arc::new(OpusTrack::new("ladybird-mic")?);
    peer.pc.add_track(local_track.track.clone()).await?;

    let offer = peer.pc.create_offer(None).await?;
    peer.pc.set_local_description(offer).await?;
    wait_for_gathering(&mut peer).await;
    let local_offer = peer.pc.local_description().await.expect("ldesc");

    log::info!("offer SDP follows on stdout, paste remote answer to stdin then press enter:");
    signal::write_to_stdout(&local_offer)?;

    let remote_answer = tokio::task::spawn_blocking(signal::read_from_stdin).await??;
    peer.pc.set_remote_description(remote_answer).await?;

    wait_until_connected(&mut state_rx, &["offerer"]).await?;
    log::info!("connected — pushing 440Hz sine for 30s");
    push_sine_to_track(local_track, 440.0)?;
    tokio::time::sleep(Duration::from_secs(30)).await;

    peer.pc.close().await?;
    Ok(())
}

async fn run_answerer() -> Result<()> {
    let (state_tx, mut state_rx) = mpsc::unbounded_channel();
    let mut peer = new_tool_peer("answerer", state_tx).await?;

    // recvonly transceiver so we can negotiate audio without a local track
    peer.pc
        .add_transceiver_from_kind(
            RtpCodecKind::Audio,
            Some(RTCRtpTransceiverInit {
                direction: RTCRtpTransceiverDirection::Recvonly,
                ..Default::default()
            }),
        )
        .await?;

    log::info!("paste remote offer to stdin then press enter:");
    let remote_offer = tokio::task::spawn_blocking(signal::read_from_stdin).await??;
    peer.pc.set_remote_description(remote_offer).await?;

    let answer = peer.pc.create_answer(None).await?;
    peer.pc.set_local_description(answer).await?;
    wait_for_gathering(&mut peer).await;
    let local_answer = peer.pc.local_description().await.expect("ldesc");

    log::info!("answer SDP on stdout:");
    signal::write_to_stdout(&local_answer)?;

    wait_until_connected(&mut state_rx, &["answerer"]).await?;
    log::info!("connected — playing for 30s");
    tokio::time::sleep(Duration::from_secs(30)).await;

    peer.pc.close().await?;
    Ok(())
}
