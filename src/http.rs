use crate::audio::PlaybackControl;
use crate::bot::BotAction;
use crate::commands::{self, SeekTarget};
use crate::queue::{format_secs, PlaybackQueue, Track};
use crate::ytdlp;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Mutex};
use tracing::{info, warn};
use tsclientlib::MessageTarget;

#[derive(Clone)]
pub struct ApiState {
    pub queue: Arc<Mutex<PlaybackQueue>>,
    pub active_control: Arc<Mutex<Option<Arc<PlaybackControl>>>>,
    pub volume_pct: Arc<AtomicU16>,
    pub action_tx: mpsc::Sender<BotAction>,
    pub ytdlp_bin: String,
    pub last_error: Arc<Mutex<Option<String>>>,
}

#[derive(Serialize)]
struct TrackView {
    title: String,
    webpage_url: String,
    duration: String,
    duration_secs: Option<u64>,
    requested_by: String,
}

impl From<&Track> for TrackView {
    fn from(t: &Track) -> Self {
        Self {
            title: t.title.clone(),
            webpage_url: t.webpage_url.clone(),
            duration: t.format_duration(),
            duration_secs: t.duration_secs,
            requested_by: t.requested_by.clone(),
        }
    }
}

#[derive(Serialize)]
struct StatusResponse {
    online: bool,
    paused: bool,
    volume: u16,
    loop_mode: &'static str,
    position_secs: Option<u64>,
    current: Option<TrackView>,
    queue: Vec<TrackView>,
    /// Sum of known durations of upcoming tracks, in seconds.
    total_queued_secs: u64,
    /// Number of upcoming tracks with unknown duration (not included in the total).
    unknown_duration_count: usize,
    last_error: Option<String>,
}

#[derive(Deserialize)]
struct CommandRequest {
    action: String,
    query: Option<String>,
    volume: Option<u16>,
    index: Option<usize>,
    target: Option<String>,
    seconds: Option<u64>,
    offset_secs: Option<i64>,
}

#[derive(Serialize)]
struct CommandResponse {
    ok: bool,
    message: String,
}

pub async fn serve(addr: String, state: ApiState) {
    let listener = match TcpListener::bind(&addr).await {
        Ok(l) => {
            info!("HTTP control API listening on http://{addr}");
            l
        }
        Err(e) => {
            warn!("Failed to bind HTTP control API on {addr}: {e}");
            return;
        }
    };

    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let st = state.clone();
                tokio::spawn(async move {
                    if let Err(e) = handle_conn(stream, st).await {
                        warn!("HTTP control connection error: {e}");
                    }
                });
            }
            Err(e) => warn!("HTTP accept error: {e}"),
        }
    }
}

async fn handle_conn(mut stream: TcpStream, state: ApiState) -> anyhow::Result<()> {
    let (reader, mut writer) = stream.split();
    let mut buf = BufReader::new(reader);

    let mut request_line = String::new();
    if buf.read_line(&mut request_line).await? == 0 {
        return Ok(());
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    let mut content_length: usize = 0;
    loop {
        let mut line = String::new();
        if buf.read_line(&mut line).await? == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
    }

    let mut body = vec![0u8; content_length.min(64 * 1024)];
    if !body.is_empty() {
        buf.read_exact(&mut body).await?;
    }

    let (status, json_body) = match (method, path) {
        ("GET", "/status") => {
            let status = build_status(&state).await;
            ("200 OK", serde_json::to_string(&status)?)
        }
        ("POST", "/command") => match serde_json::from_slice::<CommandRequest>(&body) {
            Ok(req) => {
                let (ok, msg) = execute_command(&state, req).await;
                let code = if ok { "200 OK" } else { "400 Bad Request" };
                (code, serde_json::to_string(&CommandResponse { ok, message: msg })?)
            }
            Err(e) => (
                "400 Bad Request",
                serde_json::to_string(&CommandResponse {
                    ok: false,
                    message: format!("invalid JSON: {e}"),
                })?,
            ),
        },
        _ => (
            "404 Not Found",
            serde_json::to_string(&CommandResponse {
                ok: false,
                message: "not found".to_string(),
            })?,
        ),
    };

    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json_body}",
        json_body.len()
    );
    writer.write_all(resp.as_bytes()).await?;
    Ok(())
}

async fn build_status(state: &ApiState) -> StatusResponse {
    let (paused, position_secs) = {
        let ctrl = state.active_control.lock().await;
        match ctrl.as_ref() {
            Some(c) => (c.paused.load(Ordering::Relaxed), Some(c.position_secs())),
            None => (false, None),
        }
    };
    let volume = state.volume_pct.load(Ordering::Relaxed);
    let last_error = state.last_error.lock().await.clone();
    let q = state.queue.lock().await;
    let (total_queued_secs, unknown_duration_count) = q.total_upcoming_secs();
    StatusResponse {
        online: true,
        paused,
        volume,
        loop_mode: q.loop_mode.label(),
        position_secs,
        current: q.current.as_ref().map(TrackView::from),
        queue: q.upcoming.iter().map(TrackView::from).collect(),
        total_queued_secs,
        unknown_duration_count,
        last_error,
    }
}

async fn execute_command(state: &ApiState, req: CommandRequest) -> (bool, String) {
    match req.action.as_str() {
        "play" | "playnext" => {
            // playnext inserts the resolved tracks at the front of the queue.
            let front = req.action == "playnext";
            let query = req.query.unwrap_or_default().trim().to_string();
            if query.is_empty() {
                return (false, "query is required".to_string());
            }
            *state.last_error.lock().await = None;
            match ytdlp::resolve_query(&state.ytdlp_bin, &query, "dashboard").await {
                Ok(tracks) => {
                    let is_idle = state.queue.lock().await.current.is_none();
                    if is_idle && tracks.len() == 1 {
                        if let Err(e) =
                            ytdlp::resolve_stream_url(&state.ytdlp_bin, &tracks[0].webpage_url)
                                .await
                        {
                            let msg = format!("Could not stream {}: {e}", tracks[0].title);
                            *state.last_error.lock().await = Some(msg.clone());
                            return (false, msg);
                        }
                    }
                    let count = tracks.len();
                    let first = tracks.first().map(|t| t.title.clone()).unwrap_or_default();
                    let _ = state
                        .action_tx
                        .send(BotAction::Enqueue {
                            target: MessageTarget::Channel,
                            tracks,
                            front,
                        })
                        .await;
                    let label = if front { "Queued next" } else { "Queued" };
                    let msg = if count == 1 {
                        format!("{label}: {first}")
                    } else {
                        format!("{label} {count} tracks")
                    };
                    (true, msg)
                }
                Err(e) => {
                    let msg = format!("Could not load track: {e}");
                    *state.last_error.lock().await = Some(msg.clone());
                    (false, msg)
                }
            }
        }
        "pause" => {
            if let Some(ctrl) = state.active_control.lock().await.as_ref() {
                ctrl.paused.store(true, Ordering::Relaxed);
                (true, "Paused".to_string())
            } else {
                (false, "Nothing is playing".to_string())
            }
        }
        "resume" => {
            if let Some(ctrl) = state.active_control.lock().await.as_ref() {
                ctrl.paused.store(false, Ordering::Relaxed);
                (true, "Resumed".to_string())
            } else {
                (false, "Nothing is playing".to_string())
            }
        }
        "seek" => {
            let parsed = if let Some(target) = req.target.as_deref() {
                commands::parse_seek_arg(target)
            } else if let Some(secs) = req.seconds {
                Some(SeekTarget::Absolute(secs))
            } else {
                req.offset_secs.map(SeekTarget::Relative)
            };
            let Some(seek_target) = parsed else {
                return (
                    false,
                    "seek requires target (e.g. \"1:30\", \"+10\"), seconds, or offset_secs"
                        .to_string(),
                );
            };
            let ctrl = state.active_control.lock().await.clone();
            if let Some(ctrl) = ctrl {
                let duration_secs = state
                    .queue
                    .lock()
                    .await
                    .current
                    .as_ref()
                    .and_then(|t| t.duration_secs);
                match commands::resolve_seek_position(
                    ctrl.position_secs(),
                    duration_secs,
                    seek_target,
                ) {
                    Ok(secs) => {
                        ctrl.seek_to_secs(secs);
                        (true, format!("Seeked to {}", format_secs(secs)))
                    }
                    Err(msg) => (false, msg),
                }
            } else {
                (false, "Nothing is playing".to_string())
            }
        }
        "skip" => {
            *state.last_error.lock().await = None;
            if let Some(ctrl) = state.active_control.lock().await.take() {
                ctrl.stop();
            }
            let mut q = state.queue.lock().await;
            if let Some(next) = q.skip() {
                let title = next.title.clone();
                drop(q);
                let _ = state
                    .action_tx
                    .send(BotAction::StartNextTrack { track: next })
                    .await;
                (true, format!("Skipped to: {title}"))
            } else {
                let _ = state.action_tx.send(BotAction::SetNickname(None)).await;
                (true, "Skipped (queue empty)".to_string())
            }
        }
        "stop" => {
            *state.last_error.lock().await = None;
            if let Some(ctrl) = state.active_control.lock().await.take() {
                ctrl.stop();
            }
            state.queue.lock().await.clear();
            let _ = state.action_tx.send(BotAction::SetNickname(None)).await;
            (true, "Stopped and cleared queue".to_string())
        }
        "volume" => {
            let Some(v) = req.volume else {
                return (false, "volume is required".to_string());
            };
            let v = v.min(200);
            state.volume_pct.store(v, Ordering::Relaxed);
            if let Some(ctrl) = state.active_control.lock().await.as_ref() {
                ctrl.set_volume(v);
            }
            (true, format!("Volume set to {v}%"))
        }
        "shuffle" => {
            state.queue.lock().await.shuffle();
            (true, "Queue shuffled".to_string())
        }
        "loop" => {
            let mut q = state.queue.lock().await;
            q.loop_mode = q.loop_mode.next();
            (true, format!("Loop mode: {}", q.loop_mode.label()))
        }
        "bump" => {
            let Some(idx) = req.index.filter(|&i| i > 0) else {
                return (false, "1-based index is required".to_string());
            };
            let moved = state.queue.lock().await.bump(idx);
            if let Some(track) = moved {
                (true, format!("Moved #{idx} to the front: {}", track.title))
            } else {
                (false, format!("No track at #{idx}"))
            }
        }
        "remove" => {
            let Some(idx) = req.index.filter(|&i| i > 0) else {
                return (false, "1-based index is required".to_string());
            };
            if let Some(removed) = state.queue.lock().await.remove(idx) {
                (true, format!("Removed #{idx}: {}", removed.title))
            } else {
                (false, format!("No track at #{idx}"))
            }
        }
        other => (false, format!("unknown action: {other}")),
    }
}
