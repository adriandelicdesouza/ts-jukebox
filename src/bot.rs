use crate::audio::{self, PlaybackControl};
use crate::commands::{self, Command};
use crate::config::Config;
use crate::queue::{PlaybackQueue, Track};
use crate::ytdlp;
use anyhow::{bail, Context, Result};
use futures::prelude::*;
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex};
use tracing::{error, info, warn};
use tsclientlib::events::Event;
use tsclientlib::messages::c2s;
use tsclientlib::prelude::*;
use tsclientlib::{
    ChannelId, ClientId, Connection, DisconnectOptions, Identity, MessageTarget, StreamItem,
};
use tsproto_packets::packets::OutPacket;

enum BotAction {
    Reply {
        target: MessageTarget,
        text: String,
    },
    Enqueue {
        target: MessageTarget,
        tracks: Vec<Track>,
    },
    StartNextTrack {
        track: Track,
    },
    TrackFinished,
}

pub async fn run(config: Config, identity: Identity) -> Result<()> {
    let mut builder = Connection::build(config.address.clone())
        .name(config.name.clone())
        .identity(identity);

    if let Some(pwd) = &config.password {
        builder = builder.password(pwd.clone());
    }
    if let Some(chan) = &config.channel {
        builder = builder.channel(chan.clone());
    }
    if let Some(cpwd) = &config.channel_password {
        builder = builder.channel_password(cpwd.clone());
    }

    let mut con = builder.connect().context("failed to initiate connection")?;

    // Wait for initial server state synchronization.
    let first = con
        .events()
        .try_filter(|e| future::ready(matches!(e, StreamItem::BookEvents(_))))
        .next()
        .await;
    if let Some(r) = first {
        r?;
    }

    {
        let state = con.get_state()?;
        info!(
            "Connected to '{}' as '{}' (client id {:?})",
            state.server.name, config.name, state.own_client
        );
    }

    let queue = Arc::new(Mutex::new(PlaybackQueue::default()));
    let active_control: Arc<Mutex<Option<Arc<PlaybackControl>>>> = Arc::new(Mutex::new(None));
    let volume_pct = Arc::new(std::sync::atomic::AtomicU16::new(config.volume.min(200)));
    let last_reply_target: Arc<Mutex<MessageTarget>> =
        Arc::new(Mutex::new(MessageTarget::Channel));

    let (audio_tx, mut audio_rx) = mpsc::channel::<OutPacket>(32);
    let (action_tx, mut action_rx) = mpsc::channel::<BotAction>(64);

    let default_channel: ChannelId = {
        let state = con.get_state()?;
        state
            .clients
            .get(&state.own_client)
            .map(|c| c.channel)
            .unwrap_or(ChannelId(1))
    };

    loop {
        let mut events = con.events();
        tokio::select! {
            item = events.next() => {
                match item {
                    Some(Ok(StreamItem::BookEvents(book_events))) => {
                        drop(events);
                        for ev in book_events {
                            if let Event::Message { target, invoker, message } = ev {
                                let own_id = con.get_state()?.own_client;
                                if invoker.id == own_id {
                                    continue;
                                }
                                let reply_target = match target {
                                    MessageTarget::Client(_) => MessageTarget::Client(invoker.id),
                                    other => other,
                                };
                                if let Some(cmd) = commands::parse_command(&config.prefix, &message) {
                                    *last_reply_target.lock().await = reply_target;
                                    handle_command(
                                        &mut con,
                                        &config,
                                        cmd,
                                        reply_target,
                                        invoker.id,
                                        &invoker.name,
                                        default_channel,
                                        &queue,
                                        &active_control,
                                        &volume_pct,
                                        &action_tx,
                                    ).await;
                                }
                            }
                        }
                    }
                    Some(Ok(_)) => {}
                    Some(Err(e)) => {
                        bail!("TeamSpeak connection error: {e}");
                    }
                    None => {
                        bail!("TeamSpeak event stream ended");
                    }
                }
            }
            Some(packet) = audio_rx.recv() => {
                drop(events);
                if let Err(e) = con.send_audio(packet) {
                    warn!("send_audio error: {e}");
                }
            }
            Some(action) = action_rx.recv() => {
                drop(events);
                match action {
                    BotAction::Reply { target, text } => {
                        send_reply(&mut con, target, &text);
                    }
                    BotAction::Enqueue { target, tracks } => {
                        let count = tracks.len();
                        let first_title = tracks.first().map(|t| t.title.clone()).unwrap_or_default();
                        let mut q = queue.lock().await;
                        let was_idle = q.current.is_none();
                        for t in tracks {
                            q.enqueue(t);
                        }
                        if was_idle {
                            if let Some(next) = q.advance() {
                                drop(q);
                                let _ = action_tx.send(BotAction::StartNextTrack { track: next }).await;
                                if count > 1 {
                                    send_reply(&mut con, target, &format!("Queued {count} tracks."));
                                }
                            }
                        } else if count == 1 {
                            send_reply(&mut con, target, &format!("Queued: {first_title}"));
                        } else {
                            send_reply(&mut con, target, &format!("Queued {count} tracks."));
                        }
                    }
                    BotAction::StartNextTrack { track } => {
                        let reply_target = *last_reply_target.lock().await;
                        start_track_playback(
                            &mut con,
                            &config,
                            track,
                            reply_target,
                            &active_control,
                            &volume_pct,
                            &audio_tx,
                            &action_tx,
                        ).await;
                    }
                    BotAction::TrackFinished => {
                        let mut q = queue.lock().await;
                        if let Some(next) = q.advance() {
                            drop(q);
                            let _ = action_tx.send(BotAction::StartNextTrack { track: next }).await;
                        } else {
                            *active_control.lock().await = None;
                        }
                    }
                }
            }
            _ = tokio::signal::ctrl_c() => {
                drop(events);
                info!("Shutting down...");
                if let Some(ctrl) = active_control.lock().await.take() {
                    ctrl.stop();
                }
                break;
            }
        }
    }

    con.disconnect(DisconnectOptions::new())?;
    con.events().for_each(|_| future::ready(())).await;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn handle_command(
    con: &mut Connection,
    config: &Config,
    cmd: Command,
    reply_target: MessageTarget,
    invoker_id: ClientId,
    invoker_name: &str,
    default_channel: ChannelId,
    queue: &Arc<Mutex<PlaybackQueue>>,
    active_control: &Arc<Mutex<Option<Arc<PlaybackControl>>>>,
    volume_pct: &Arc<std::sync::atomic::AtomicU16>,
    action_tx: &mpsc::Sender<BotAction>,
) {
    match cmd {
        Command::Play(query) => {
            send_reply(con, reply_target, &format!("Searching: {query}"));
            let ytdlp_bin = config.ytdlp_bin.clone();
            let requester = invoker_name.to_string();
            let tx = action_tx.clone();
            tokio::spawn(async move {
                match ytdlp::resolve_query(&ytdlp_bin, &query, &requester).await {
                    Ok(tracks) => {
                        let _ = tx
                            .send(BotAction::Enqueue {
                                target: reply_target,
                                tracks,
                            })
                            .await;
                    }
                    Err(e) => {
                        let _ = tx
                            .send(BotAction::Reply {
                                target: reply_target,
                                text: format!("Could not load track: {e}"),
                            })
                            .await;
                    }
                }
            });
        }
        Command::Skip => {
            if let Some(ctrl) = active_control.lock().await.take() {
                ctrl.stop();
            }
            let mut q = queue.lock().await;
            if let Some(next) = q.skip() {
                drop(q);
                send_reply(con, reply_target, "Skipped.");
                let _ = action_tx
                    .send(BotAction::StartNextTrack { track: next })
                    .await;
            } else {
                send_reply(con, reply_target, "Skipped. Queue is now empty.");
            }
        }
        Command::Stop => {
            if let Some(ctrl) = active_control.lock().await.take() {
                ctrl.stop();
            }
            queue.lock().await.clear();
            send_reply(con, reply_target, "Playback stopped and queue cleared.");
        }
        Command::Pause => {
            if let Some(ctrl) = active_control.lock().await.as_ref() {
                ctrl.paused.store(true, std::sync::atomic::Ordering::Relaxed);
                send_reply(con, reply_target, "Paused.");
            } else {
                send_reply(con, reply_target, "Nothing is playing.");
            }
        }
        Command::Resume => {
            if let Some(ctrl) = active_control.lock().await.as_ref() {
                ctrl.paused
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                send_reply(con, reply_target, "Resumed.");
            } else {
                send_reply(con, reply_target, "Nothing is playing.");
            }
        }
        Command::Queue => {
            let q = queue.lock().await;
            let mut lines = Vec::new();
            if let Some(cur) = &q.current {
                lines.push(format!(
                    "Now: {} [{}] (by {})",
                    cur.title,
                    cur.format_duration(),
                    cur.requested_by
                ));
            }
            if q.upcoming.is_empty() {
                lines.push("Queue is empty.".to_string());
            } else {
                for (i, t) in q.upcoming.iter().take(10).enumerate() {
                    lines.push(format!(
                        "{}. {} [{}] (by {})",
                        i + 1,
                        t.title,
                        t.format_duration(),
                        t.requested_by
                    ));
                }
                if q.upcoming.len() > 10 {
                    lines.push(format!("...and {} more", q.upcoming.len() - 10));
                }
            }
            lines.push(format!("Loop: {}", q.loop_mode.label()));
            send_reply(con, reply_target, &lines.join("\n"));
        }
        Command::NowPlaying => {
            let q = queue.lock().await;
            if let Some(cur) = &q.current {
                send_reply(
                    con,
                    reply_target,
                    &format!(
                        "Now playing: {} [{}] (requested by {}) - {}",
                        cur.title,
                        cur.format_duration(),
                        cur.requested_by,
                        cur.webpage_url
                    ),
                );
            } else {
                send_reply(con, reply_target, "Nothing is currently playing.");
            }
        }
        Command::Volume(None) => {
            let v = volume_pct.load(std::sync::atomic::Ordering::Relaxed);
            send_reply(con, reply_target, &format!("Volume: {v}%"));
        }
        Command::Volume(Some(v)) => {
            volume_pct.store(v, std::sync::atomic::Ordering::Relaxed);
            if let Some(ctrl) = active_control.lock().await.as_ref() {
                ctrl.set_volume(v);
            }
            send_reply(con, reply_target, &format!("Volume set to {v}%"));
        }
        Command::Come => {
            let target_channel = con
                .get_state()
                .ok()
                .and_then(|s| s.clients.get(&invoker_id).map(|c| c.channel));
            if let Some(ch) = target_channel {
                move_to_channel(con, ch);
                send_reply(con, reply_target, "Moved to your channel.");
            }
        }
        Command::Leave => {
            move_to_channel(con, default_channel);
            send_reply(con, reply_target, "Returned to default channel.");
        }
        Command::Shuffle => {
            queue.lock().await.shuffle();
            send_reply(con, reply_target, "Queue shuffled.");
        }
        Command::Loop => {
            let mut q = queue.lock().await;
            q.loop_mode = q.loop_mode.next();
            send_reply(
                con,
                reply_target,
                &format!("Loop mode: {}", q.loop_mode.label()),
            );
        }
        Command::Remove(idx) => {
            if let Some(removed) = queue.lock().await.remove(idx) {
                send_reply(
                    con,
                    reply_target,
                    &format!("Removed #{idx}: {}", removed.title),
                );
            } else {
                send_reply(con, reply_target, &format!("No track at position #{idx}."));
            }
        }
        Command::Help => {
            send_reply(con, reply_target, &commands::help_text(&config.prefix));
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn start_track_playback(
    con: &mut Connection,
    config: &Config,
    track: Track,
    reply_target: MessageTarget,
    active_control: &Arc<Mutex<Option<Arc<PlaybackControl>>>>,
    volume_pct: &Arc<std::sync::atomic::AtomicU16>,
    audio_tx: &mpsc::Sender<OutPacket>,
    action_tx: &mpsc::Sender<BotAction>,
) {
    if let Some(prev) = active_control.lock().await.take() {
        prev.stop();
    }

    let vol = volume_pct.load(std::sync::atomic::Ordering::Relaxed);
    let ctrl = PlaybackControl::new(vol);
    *active_control.lock().await = Some(ctrl.clone());

    send_reply(
        con,
        reply_target,
        &format!(
            "Now playing: {} [{}] (requested by {})",
            track.title,
            track.format_duration(),
            track.requested_by
        ),
    );

    let ytdlp_bin = config.ytdlp_bin.clone();
    let ffmpeg_bin = config.ffmpeg_bin.clone();
    let audio_tx = audio_tx.clone();
    let action_tx = action_tx.clone();

    tokio::spawn(async move {
        match ytdlp::resolve_stream_url(&ytdlp_bin, &track.webpage_url).await {
            Ok(stream_url) => {
                match audio::stream_track_audio(ffmpeg_bin, stream_url, ctrl.clone(), audio_tx)
                    .await
                {
                    Ok(true) => {
                        let _ = action_tx.send(BotAction::TrackFinished).await;
                    }
                    Ok(false) => {}
                    Err(e) => {
                        error!("Audio playback failed for '{}': {e:#}", track.title);
                        let _ = action_tx
                            .send(BotAction::Reply {
                                target: reply_target,
                                text: format!("Playback error for {}: {e}", track.title),
                            })
                            .await;
                        let _ = action_tx.send(BotAction::TrackFinished).await;
                    }
                }
            }
            Err(e) => {
                error!("Stream lookup failed for '{}': {e:#}", track.title);
                let _ = action_tx
                    .send(BotAction::Reply {
                        target: reply_target,
                        text: format!("Failed to stream {}: {e}", track.title),
                    })
                    .await;
                let _ = action_tx.send(BotAction::TrackFinished).await;
            }
        }
    });
}

fn send_reply(con: &mut Connection, target: MessageTarget, text: &str) {
    let cmd = match con.get_state() {
        Ok(state) => state.send_message(target, text),
        Err(e) => {
            warn!("Failed to get connection state for reply: {e}");
            return;
        }
    };
    if let Err(e) = cmd.send(con) {
        warn!("Failed to send chat reply: {e}");
    }
}

fn move_to_channel(con: &mut Connection, channel_id: ChannelId) {
    let own_id = match con.get_state() {
        Ok(state) => state.own_client,
        Err(_) => return,
    };
    let cmd = c2s::OutClientMoveMessage::new(&mut std::iter::once(c2s::OutClientMovePart {
        client_id: own_id,
        channel_id,
        channel_password: None,
    }));
    if let Err(e) = cmd.send(con) {
        warn!("Failed to move bot channel: {e}");
    }
}
