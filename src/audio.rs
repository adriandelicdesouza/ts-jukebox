use crate::ytdlp::ResolvedStream;
use anyhow::{bail, Context, Result};
use std::io::Read;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tokio::time::{self, Duration, MissedTickBehavior};
use tracing::{debug, warn};
use tsproto_packets::packets::{AudioData, CodecType, OutAudio, OutPacket};

/// Control signal for the active audio stream.
#[derive(Debug)]
pub struct PlaybackControl {
    pub paused: AtomicBool,
    pub stopped: AtomicBool,
    pub volume_pct: AtomicU16,
    pub elapsed_ms: AtomicU64,
    pub pending_seek_ms: Mutex<Option<u64>>,
    pub restart_notify: tokio::sync::Notify,
}

impl PlaybackControl {
    pub fn new(volume_pct: u16) -> Arc<Self> {
        Arc::new(Self {
            paused: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            volume_pct: AtomicU16::new(volume_pct.min(200)),
            elapsed_ms: AtomicU64::new(0),
            pending_seek_ms: Mutex::new(None),
            restart_notify: tokio::sync::Notify::new(),
        })
    }

    pub fn position_secs(&self) -> u64 {
        self.elapsed_ms.load(Ordering::Relaxed) / 1000
    }

    pub fn set_volume(&self, pct: u16) {
        self.volume_pct.store(pct.min(200), Ordering::Relaxed);
        self.restart_notify.notify_one();
    }

    /// Seek to an absolute timestamp in seconds, restarting the decoder at that offset.
    pub fn seek_to_secs(&self, secs: u64) {
        let target_ms = secs.saturating_mul(1000);
        self.elapsed_ms.store(target_ms, Ordering::Relaxed);
        *self.pending_seek_ms.lock().unwrap() = Some(target_ms);
        self.restart_notify.notify_one();
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.restart_notify.notify_one();
    }
}

/// Input source for [`stream_track_audio`].
#[derive(Debug, Clone)]
pub enum StreamInput {
    /// Direct stream URL and HTTP headers passed to `ffmpeg`.
    Direct(ResolvedStream),
    /// Pipe audio bytes from `yt-dlp -o -` into `ffmpeg -i pipe:0`.
    YtDlpPipe {
        ytdlp_bin: String,
        webpage_url: String,
    },
}

struct ChildGuard(Option<std::process::Child>);

impl ChildGuard {
    fn kill_and_wait(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        self.0
            .take()
            .expect("child already waited")
            .wait()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill_and_wait();
    }
}

/// Stream an audio source as 20ms `OpusMusic` TeamSpeak packets.
///
/// Returns `Ok(true)` if the track finished naturally, `Ok(false)` if stopped early.
pub async fn stream_track_audio(
    ffmpeg_bin: String,
    stream: StreamInput,
    control: Arc<PlaybackControl>,
    packet_tx: mpsc::Sender<OutPacket>,
) -> Result<bool> {
    let mut elapsed_ms: u64 = 0;

    loop {
        if control.stopped.load(Ordering::Relaxed) {
            return Ok(false);
        }

        if let Some(seek_ms) = control.pending_seek_ms.lock().unwrap().take() {
            elapsed_ms = seek_ms;
        }
        control.elapsed_ms.store(elapsed_ms, Ordering::Relaxed);

        let volume = f32::from(control.volume_pct.load(Ordering::Relaxed)) / 100.0;
        let seek_secs = elapsed_ms as f64 / 1000.0;

        let (frame_tx, mut frame_rx) = mpsc::channel::<Vec<u8>>(32);
        let child_kill = Arc::new(AtomicBool::new(false));
        let child_kill_reader = child_kill.clone();
        let ffmpeg_bin_clone = ffmpeg_bin.clone();
        let stream_clone = stream.clone();

        let reader_handle = tokio::task::spawn_blocking(move || {
            decode_to_ogg_opus(
                &ffmpeg_bin_clone,
                &stream_clone,
                seek_secs,
                volume,
                frame_tx,
                &child_kill_reader,
            )
        });

        let mut ticker = time::interval(Duration::from_millis(20));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);

        let mut restart_requested = false;
        let mut finished_naturally = false;

        loop {
            if control.stopped.load(Ordering::Relaxed) {
                child_kill.store(true, Ordering::Relaxed);
                break;
            }

            if control.paused.load(Ordering::Relaxed) {
                tokio::select! {
                    _ = time::sleep(Duration::from_millis(50)) => {}
                    _ = control.restart_notify.notified() => {
                        if control.stopped.load(Ordering::Relaxed) {
                            child_kill.store(true, Ordering::Relaxed);
                            break;
                        }
                        if control.pending_seek_ms.lock().unwrap().is_some() {
                            restart_requested = true;
                            child_kill.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                }
                continue;
            }

            tokio::select! {
                _ = ticker.tick() => {
                    match frame_rx.recv().await {
                        Some(frame) => {
                            elapsed_ms += 20;
                            control.elapsed_ms.store(elapsed_ms, Ordering::Relaxed);
                            let packet = OutAudio::new(&AudioData::C2S {
                                id: 0,
                                codec: CodecType::OpusMusic,
                                data: &frame,
                            });
                            if packet_tx.send(packet).await.is_err() {
                                child_kill.store(true, Ordering::Relaxed);
                                return Ok(false);
                            }
                        }
                        None => {
                            finished_naturally = true;
                            break;
                        }
                    }
                }
                _ = control.restart_notify.notified() => {
                    if !control.stopped.load(Ordering::Relaxed) {
                        restart_requested = true;
                    }
                    child_kill.store(true, Ordering::Relaxed);
                    break;
                }
            }
        }

        drop(frame_rx);
        let reader_res = reader_handle.await;

        if control.stopped.load(Ordering::Relaxed) {
            return Ok(false);
        }
        if restart_requested {
            match reader_res {
                Ok(Ok(())) | Ok(Err(_)) => {}
                Err(e) => warn!("decoder task join error during restart: {e}"),
            }
            debug!("restarting ffmpeg at {:.2}s", elapsed_ms as f64 / 1000.0);
            continue;
        }
        match reader_res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(e),
            Err(e) => bail!("decoder task join error: {e}"),
        }
        if finished_naturally {
            return Ok(true);
        }
    }
}

fn decode_to_ogg_opus(
    ffmpeg_bin: &str,
    stream: &StreamInput,
    seek_secs: f64,
    volume: f32,
    frame_tx: mpsc::Sender<Vec<u8>>,
    stop_flag: &AtomicBool,
) -> Result<()> {
    let mut cmd = std::process::Command::new(ffmpeg_bin);
    cmd.args(["-hide_banner", "-loglevel", "error"]);

    let mut ytdlp_guard = ChildGuard(None);
    let mut ytdlp_stderr_handle = None;

    match stream {
        StreamInput::Direct(resolved) => {
            cmd.args([
                "-reconnect",
                "1",
                "-reconnect_streamed",
                "1",
                "-reconnect_delay_max",
                "5",
            ]);

            if let Some(ua) = &resolved.user_agent {
                cmd.args(["-user_agent", ua]);
            }
            if !resolved.headers.is_empty() {
                let joined: String = resolved
                    .headers
                    .iter()
                    .map(|(k, v)| format!("{k}: {v}\r\n"))
                    .collect();
                cmd.args(["-headers", &joined]);
            }

            if seek_secs > 0.1 {
                cmd.args(["-ss", &format!("{seek_secs:.2}")]);
            }

            cmd.args(["-i", &resolved.url]);
        }
        StreamInput::YtDlpPipe {
            ytdlp_bin,
            webpage_url,
        } => {
            let mut yt = std::process::Command::new(ytdlp_bin);
            yt.args([
                "--no-warnings",
                "--no-playlist",
                "--no-progress",
                "-f",
                "bestaudio/best",
                "-o",
                "-",
            ]);
            if let Some(cookies) = crate::ytdlp::cookies_path() {
                yt.arg("--cookies").arg(cookies);
            }
            yt.arg(webpage_url)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            let mut yt_child = yt
                .spawn()
                .with_context(|| format!("failed to spawn {ytdlp_bin}"))?;
            let yt_stdout = yt_child
                .stdout
                .take()
                .context("yt-dlp stdout missing")?;
            ytdlp_stderr_handle = yt_child.stderr.take().map(|mut err| {
                std::thread::spawn(move || {
                    let mut buf = String::new();
                    let _ = err.read_to_string(&mut buf);
                    buf
                })
            });
            ytdlp_guard = ChildGuard(Some(yt_child));

            cmd.stdin(Stdio::from(yt_stdout));
            cmd.args(["-i", "pipe:0"]);
            if seek_secs > 0.1 {
                cmd.args(["-ss", &format!("{seek_secs:.2}")]);
            }
        }
    }

    cmd.args([
        "-vn",
        "-ac",
        "2",
        "-ar",
        "48000",
        "-filter:a",
        &format!("volume={volume:.2}"),
        "-c:a",
        "libopus",
        "-b:a",
        "96k",
        "-vbr",
        "off",
        "-frame_duration",
        "20",
        "-application",
        "audio",
        "-f",
        "ogg",
        "pipe:1",
    ])
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let mut child_raw = cmd.spawn().with_context(|| format!("failed to spawn {ffmpeg_bin}"))?;
    let mut stdout = child_raw.stdout.take().context("ffmpeg stdout missing")?;
    let stderr_handle = child_raw.stderr.take().map(|mut err| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = err.read_to_string(&mut buf);
            buf
        })
    });
    let mut child = ChildGuard(Some(child_raw));

    let mut packet_index = 0u64;
    let mut current_packet = Vec::new();
    let mut header = [0u8; 27];

    while !stop_flag.load(Ordering::Relaxed) {
        match stdout.read_exact(&mut header) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => {
                child.kill_and_wait();
                ytdlp_guard.kill_and_wait();
                return Err(e).context("error reading ogg page header from ffmpeg");
            }
        }

        if &header[0..4] != b"OggS" {
            child.kill_and_wait();
            ytdlp_guard.kill_and_wait();
            bail!("invalid OggS page header from ffmpeg");
        }

        let num_segments = header[26] as usize;
        let mut seg_table = vec![0u8; num_segments];
        stdout
            .read_exact(&mut seg_table)
            .context("error reading ogg segment table")?;

        for &seg_len in &seg_table {
            let len = seg_len as usize;
            if len > 0 {
                let start = current_packet.len();
                current_packet.resize(start + len, 0);
                stdout
                    .read_exact(&mut current_packet[start..])
                    .context("error reading ogg segment payload")?;
            }
            if seg_len < 255 {
                let pkt = std::mem::take(&mut current_packet);
                // Skip OpusHead and OpusTags header packets.
                if packet_index >= 2 && !pkt.is_empty() {
                    if frame_tx.blocking_send(pkt).is_err() {
                        child.kill_and_wait();
                        ytdlp_guard.kill_and_wait();
                        return Ok(());
                    }
                }
                packet_index += 1;
            }
        }
    }

    if stop_flag.load(Ordering::Relaxed) {
        child.kill_and_wait();
        ytdlp_guard.kill_and_wait();
        return Ok(());
    }

    let status = child.wait().context("failed to wait for ffmpeg")?;
    ytdlp_guard.kill_and_wait();
    let stderr_msg = stderr_handle
        .and_then(|h| h.join().ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let ytdlp_err = ytdlp_stderr_handle
        .and_then(|h| h.join().ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    if !status.success() {
        let detail = [stderr_msg, ytdlp_err]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" | ");
        if detail.is_empty() {
            bail!("ffmpeg exited with {status}");
        }
        bail!("ffmpeg exited with {status}: {detail}");
    }
    if packet_index == 0 {
        let detail = [stderr_msg, ytdlp_err]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" | ");
        if detail.is_empty() {
            bail!("ffmpeg produced no audio output");
        }
        bail!("ffmpeg produced no audio output: {detail}");
    }
    Ok(())
}
