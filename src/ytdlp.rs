use crate::queue::Track;
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use tokio::process::Command;

#[derive(Debug, Deserialize)]
struct YtDlpOutput {
    title: Option<String>,
    webpage_url: Option<String>,
    url: Option<String>,
    duration: Option<f64>,
    entries: Option<Vec<YtDlpEntry>>,
}

#[derive(Debug, Deserialize)]
struct YtDlpEntry {
    title: Option<String>,
    url: Option<String>,
    webpage_url: Option<String>,
    duration: Option<f64>,
}

/// Resolve a YouTube URL, playlist, or search query into one or more [`Track`] items.
pub async fn resolve_query(
    ytdlp_bin: &str,
    query: &str,
    requested_by: &str,
) -> Result<Vec<Track>> {
    let target = if query.starts_with("http://") || query.starts_with("https://") {
        query.to_string()
    } else {
        format!("ytsearch1:{query}")
    };

    let output = Command::new(ytdlp_bin)
        .args([
            "--no-warnings",
            "--dump-single-json",
            "--flat-playlist",
            "--no-check-certificates",
            &target,
        ])
        .output()
        .await
        .with_context(|| format!("failed to spawn {ytdlp_bin}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("yt-dlp failed: {}", stderr.trim());
    }

    let stdout = String::from_utf8(output.stdout).context("yt-dlp output was not valid UTF-8")?;
    parse_ytdlp_json(&stdout, requested_by)
}

/// Resolve the direct playable audio stream URL for a track right before playback.
pub async fn resolve_stream_url(ytdlp_bin: &str, webpage_url: &str) -> Result<String> {
    let output = Command::new(ytdlp_bin)
        .args([
            "--no-warnings",
            "-f",
            "bestaudio/best",
            "-g",
            "--no-playlist",
            webpage_url,
        ])
        .output()
        .await
        .with_context(|| format!("failed to spawn {ytdlp_bin}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("yt-dlp stream lookup failed: {}", stderr.trim());
    }

    let url = String::from_utf8(output.stdout)
        .context("yt-dlp URL was not valid UTF-8")?
        .lines()
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .context("yt-dlp returned no stream URL")?;

    Ok(url)
}

fn parse_ytdlp_json(json_str: &str, requested_by: &str) -> Result<Vec<Track>> {
    let parsed: YtDlpOutput =
        serde_json::from_str(json_str).context("failed to parse yt-dlp JSON")?;

    if let Some(entries) = parsed.entries {
        let tracks: Vec<Track> = entries
            .into_iter()
            .filter_map(|e| {
                let url = e.webpage_url.or(e.url)?;
                Some(Track {
                    title: e.title.unwrap_or_else(|| "Unknown Track".to_string()),
                    webpage_url: url,
                    duration_secs: e.duration.map(|d| d.max(0.0) as u64),
                    requested_by: requested_by.to_string(),
                })
            })
            .collect();
        if tracks.is_empty() {
            bail!("no playable tracks found");
        }
        return Ok(tracks);
    }

    let webpage_url = parsed
        .webpage_url
        .or(parsed.url)
        .context("yt-dlp returned no URL")?;

    Ok(vec![Track {
        title: parsed.title.unwrap_or_else(|| "Unknown Track".to_string()),
        webpage_url,
        duration_secs: parsed.duration.map(|d| d.max(0.0) as u64),
        requested_by: requested_by.to_string(),
    }])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_single_video_json() {
        let json = r#"{"title":"Test Song","webpage_url":"https://www.youtube.com/watch?v=123","duration":184.5}"#;
        let tracks = parse_ytdlp_json(json, "alice").unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].title, "Test Song");
        assert_eq!(tracks[0].duration_secs, Some(184));
        assert_eq!(tracks[0].requested_by, "alice");
    }

    #[test]
    fn parses_search_or_playlist_entries() {
        let json = r#"{"entries":[{"title":"Hit 1","url":"https://youtu.be/aaa","duration":60.0},{"title":"Hit 2","webpage_url":"https://youtu.be/bbb","duration":90.0}]}"#;
        let tracks = parse_ytdlp_json(json, "bob").unwrap();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].webpage_url, "https://youtu.be/aaa");
        assert_eq!(tracks[1].title, "Hit 2");
    }
}
