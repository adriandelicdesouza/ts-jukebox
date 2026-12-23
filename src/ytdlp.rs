use crate::queue::Track;
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;
use tokio::process::Command;

/// Resolved direct audio stream URL and HTTP headers from `yt-dlp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedStream {
    pub url: String,
    pub user_agent: Option<String>,
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Deserialize)]
struct YtDlpStreamOutput {
    url: Option<String>,
    http_headers: Option<HashMap<String, String>>,
}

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

pub fn cookies_path() -> Option<PathBuf> {
    if let Ok(val) = std::env::var("YTDLP_COOKIES") {
        let p = PathBuf::from(val.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    let default = PathBuf::from("/data/cookies.txt");
    if default.is_file() {
        return Some(default);
    }
    None
}

fn format_ytdlp_error(stderr: &str) -> String {
    let trimmed = stderr.trim();
    if trimmed.contains("Sign in to confirm your age") {
        return "age-restricted video on YouTube (add /data/cookies.txt to play)".to_string();
    }
    if trimmed.contains("Sign in to confirm you’re not a bot")
        || trimmed.contains("Sign in to confirm you're not a bot")
    {
        return "YouTube bot check triggered (add /data/cookies.txt to play)".to_string();
    }
    let first_line = trimmed.lines().next().unwrap_or(trimmed);
    first_line
        .split(" Use --cookies")
        .next()
        .unwrap_or(first_line)
        .trim()
        .to_string()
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

    let mut cmd = Command::new(ytdlp_bin);
    cmd.args([
        "--no-warnings",
        "--dump-single-json",
        "--flat-playlist",
        "--no-check-certificates",
    ]);
    if let Some(cookies) = cookies_path() {
        cmd.arg("--cookies").arg(cookies);
    }
    cmd.arg(&target);

    let output = cmd
        .output()
        .await
        .with_context(|| format!("failed to spawn {ytdlp_bin}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("yt-dlp failed: {}", format_ytdlp_error(&stderr));
    }

    let stdout = String::from_utf8(output.stdout).context("yt-dlp output was not valid UTF-8")?;
    parse_ytdlp_json(&stdout, requested_by)
}

/// Resolve the direct playable audio stream URL and HTTP headers for a track right before playback.
pub async fn resolve_stream_url(ytdlp_bin: &str, webpage_url: &str) -> Result<ResolvedStream> {
    let mut cmd = Command::new(ytdlp_bin);
    cmd.args(["--no-warnings", "-f", "bestaudio/best", "-j", "--no-playlist"]);
    if let Some(cookies) = cookies_path() {
        cmd.arg("--cookies").arg(cookies);
    }
    cmd.arg(webpage_url);

    let output = cmd
        .output()
        .await
        .with_context(|| format!("failed to spawn {ytdlp_bin}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("yt-dlp stream lookup failed: {}", format_ytdlp_error(&stderr));
    }

    let stdout =
        String::from_utf8(output.stdout).context("yt-dlp stream JSON was not valid UTF-8")?;
    parse_stream_json(&stdout)
}

fn parse_stream_json(json_str: &str) -> Result<ResolvedStream> {
    let parsed: YtDlpStreamOutput =
        serde_json::from_str(json_str).context("failed to parse yt-dlp stream JSON")?;
    let url = parsed
        .url
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .context("yt-dlp returned no stream URL")?;

    let mut user_agent = None;
    let mut headers = Vec::new();
    if let Some(map) = parsed.http_headers {
        for (k, v) in map {
            if k.eq_ignore_ascii_case("user-agent") {
                user_agent = Some(v);
            } else {
                headers.push((k, v));
            }
        }
        headers.sort_by(|a, b| a.0.cmp(&b.0));
    }

    Ok(ResolvedStream {
        url,
        user_agent,
        headers,
    })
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

    #[test]
    fn formats_age_restricted_error_concisely() {
        let raw = "ERROR: [youtube] XtX0pTx1sxE: Sign in to confirm your age. This video may be inappropriate for some users. Use --cookies-from-browser or --cookies for the authentication.";
        assert_eq!(
            format_ytdlp_error(raw),
            "age-restricted video on YouTube (add /data/cookies.txt to play)"
        );
    }

    #[test]
    fn parses_stream_json_with_http_headers() {
        let json = r#"{"url":"https://rr8.googlevideo.com/videoplayback?itag=251","http_headers":{"User-Agent":"Mozilla/5.0","Accept-Language":"en-us,en;q=0.5","Accept":"*/*"}}"#;
        let stream = parse_stream_json(json).unwrap();
        assert_eq!(
            stream.url,
            "https://rr8.googlevideo.com/videoplayback?itag=251"
        );
        assert_eq!(stream.user_agent.as_deref(), Some("Mozilla/5.0"));
        assert_eq!(
            stream.headers,
            vec![
                ("Accept".to_string(), "*/*".to_string()),
                ("Accept-Language".to_string(), "en-us,en;q=0.5".to_string()),
            ]
        );
    }
}
