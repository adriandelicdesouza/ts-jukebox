use clap::Parser;
use std::path::PathBuf;

/// Configuration for the ts-jukebox TeamSpeak music bot.
#[derive(Parser, Debug, Clone)]
#[command(name = "ts-jukebox", version, about = "TeamSpeak 3 & 6 YouTube music bot")]
pub struct Config {
    /// TeamSpeak server address (host or host:port).
    #[arg(short = 'a', long, env = "TS_ADDRESS", default_value = "127.0.0.1:9987")]
    pub address: String,

    /// Optional TeamSpeak server join password.
    #[arg(short = 'p', long, env = "TS_PASSWORD")]
    pub password: Option<String>,

    /// Bot display name in TeamSpeak.
    #[arg(short = 'n', long, env = "TS_NAME", default_value = "ts-jukebox")]
    pub name: String,

    /// Optional channel path or name to join on connect.
    #[arg(short = 'c', long, env = "TS_CHANNEL")]
    pub channel: Option<String>,

    /// Optional channel password.
    #[arg(long, env = "TS_CHANNEL_PASSWORD")]
    pub channel_password: Option<String>,

    /// Path to persist the bot's cryptographic identity.
    #[arg(long, env = "TS_IDENTITY_FILE", default_value = "identity.txt")]
    pub identity_file: PathBuf,

    /// Optional raw TeamSpeak identity string (overrides identity_file).
    #[arg(long, env = "TS_IDENTITY")]
    pub identity: Option<String>,

    /// Command prefix for TeamSpeak chat commands.
    #[arg(long, env = "TS_PREFIX", default_value = "!")]
    pub prefix: String,

    /// Initial playback volume percentage (0-200).
    #[arg(short = 'v', long, env = "TS_VOLUME", default_value_t = 50)]
    pub volume: u16,

    /// Path to yt-dlp binary.
    #[arg(long, env = "YTDLP_BIN", default_value = "yt-dlp")]
    pub ytdlp_bin: String,

    /// Path to ffmpeg binary.
    #[arg(long, env = "FFMPEG_BIN", default_value = "ffmpeg")]
    pub ffmpeg_bin: String,

    /// Optional local HTTP control API bind address.
    #[arg(long, env = "TS_HTTP_ADDR", default_value = "127.0.0.1:9876")]
    pub http_addr: String,
}
