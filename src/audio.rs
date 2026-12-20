use anyhow::{bail, Context, Result};
use std::io::Read;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::Arc;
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
    pub restart_notify: tokio::sync::Notify,
}

impl PlaybackControl {
    pub fn new(volume_pct: u16) -> Arc<Self> {
        Arc::new(Self {
            paused: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            volume_pct: AtomicU16::new(volume_pct.min(200)),
            restart_notify: tokio::sync::Notify::new(),
        })
    }

    pub fn set_volume(&self, pct: u16) {
        self.volume_pct.store(pct.min(200), Ordering::Relaxed);
        self.restart_notify.notify_one();
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.restart_notify.notify_one();
    }
}

/// Stream a direct audio URL as 20ms `OpusMusic` TeamSpeak packets.
///
/// Returns `Ok(true)` if the track finished naturally, `Ok(false)` if stopped early.
pub async fn stream_track_audio(
    ffmpeg_bin: String,
    stream_url: String,
    control: Arc<PlaybackControl>,
    packet_tx: mpsc::Sender<OutPacket>,
) -> Result<bool> {
    let mut elapsed_ms: u64 = 0;

    loop {
        if control.stopped.load(Ordering::Relaxed) {
            return Ok(false);
        }

        let volume = f32::from(control.volume_pct.load(Ordering::Relaxed)) / 100.0;
        let seek_secs = elapsed_ms as f64 / 1000.0;

        let (frame_tx, mut frame_rx) = mpsc::channel::<Vec<u8>>(32);
        let child_kill = Arc::new(AtomicBool::new(false));
        let child_kill_reader = child_kill.clone();
        let ffmpeg_bin_clone = ffmpeg_bin.clone();
        let url_clone = stream_url.clone();

        let reader_handle = tokio::task::spawn_blocking(move || {
            decode_to_ogg_opus(
                &ffmpeg_bin_clone,
                &url_clone,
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
                    }
                }
                continue;
            }

            tokio::select! {
                _ = ticker.tick() => {
                    match frame_rx.recv().await {
                        Some(frame) => {
                            elapsed_ms += 20;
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

        match reader_handle.await {
            Ok(Ok(())) => {}
            Ok(Err(e)) if !child_kill.load(Ordering::Relaxed) => {
                warn!("ffmpeg/ogg decoder error: {e:#}");
            }
            Ok(Err(_)) => {}
            Err(e) => warn!("decoder task join error: {e}"),
        }

        if control.stopped.load(Ordering::Relaxed) {
            return Ok(false);
        }
        if restart_requested {
            debug!("restarting ffmpeg at {:.2}s for volume update", elapsed_ms as f64 / 1000.0);
            continue;
        }
        if finished_naturally {
            return Ok(true);
        }
    }
}

fn decode_to_ogg_opus(
    ffmpeg_bin: &str,
    stream_url: &str,
    seek_secs: f64,
    volume: f32,
    frame_tx: mpsc::Sender<Vec<u8>>,
    stop_flag: &AtomicBool,
) -> Result<()> {
    let mut cmd = std::process::Command::new(ffmpeg_bin);
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-reconnect",
        "1",
        "-reconnect_streamed",
        "1",
        "-reconnect_delay_max",
        "5",
    ]);

    if seek_secs > 0.1 {
        cmd.args(["-ss", &format!("{seek_secs:.2}")]);
    }

    cmd.args([
        "-i",
        stream_url,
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

    let mut child = cmd.spawn().with_context(|| format!("failed to spawn {ffmpeg_bin}"))?;
    let mut stdout = child.stdout.take().context("ffmpeg stdout missing")?;

    let mut packet_index = 0u64;
    let mut current_packet = Vec::new();
    let mut header = [0u8; 27];

    while !stop_flag.load(Ordering::Relaxed) {
        match stdout.read_exact(&mut header) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e).context("error reading ogg page header from ffmpeg");
            }
        }

        if &header[0..4] != b"OggS" {
            let _ = child.kill();
            let _ = child.wait();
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
                        let _ = child.kill();
                        let _ = child.wait();
                        return Ok(());
                    }
                }
                packet_index += 1;
            }
        }
    }

    let _ = child.kill();
    let _ = child.wait();
    Ok(())
}
