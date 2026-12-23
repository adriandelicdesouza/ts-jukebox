# ts-jukebox

Open-source TeamSpeak 3 & TeamSpeak 6 YouTube music bot written in Rust.

`ts-jukebox` connects directly to your TeamSpeak server as a standard voice client (using [`tsclientlib`](https://github.com/ReSpeak/tsclientlib)) and streams 48 kHz stereo `OpusMusic` audio—no official TeamSpeak client, virtual sound card, or ServerQuery required.

## Features

- **TeamSpeak 3 & 6 compatible** — speaks the native TeamSpeak UDP voice protocol.
- **YouTube search, URLs & playlists** — powered by `yt-dlp` and `ffmpeg`.
- **Queue management** — `!play`, `!skip`, `!pause`, `!resume`, `!stop`, `!queue`, `!now`, `!shuffle`, `!loop`, `!remove`, `!playnext`, `!bump`.
- **Volume control** — `!vol <0-200>` adjusts playback volume on the fly.
- **Channel following** — `!come` moves the bot to your current channel; `!leave` returns it to its starting channel.
- **Persistent identity** — automatically generates and saves `identity.txt` so the bot keeps its UID and server permissions across restarts.

## Chat Commands

Send commands in the channel chat or via private message to the bot:

| Command | Alias | Description |
| --- | --- | --- |
| `!play <url or search>` | `!p` | Play or queue a YouTube video, playlist, or search query |
| `!playnext <url or search>` | `!pn` | Queue a track to play right after the current one (queue order otherwise unchanged) |
| `!skip` | `!s`, `!next` | Skip the current track |
| `!pause` | — | Pause playback |
| `!resume` | `!unpause` | Resume playback |
| `!seek <time\|+sec\|-sec>` | `!jump` | Seek to timestamp (`1:30`, `90`) or offset (`+10`, `-30s`) |
| `!ff [sec]` | `!fwd`, `!forward` | Seek forward (default `10s`) |
| `!rw [sec]` | `!rew`, `!rewind` | Seek backward (default `10s`) |
| `!stop` | — | Stop playback and clear the queue |
| `!queue` | `!q` | Show the current track and upcoming queue |
| `!now` | `!np` | Show details for the currently playing track |
| `!vol [0-200]` | `!volume` | Get or set playback volume percentage |
| `!shuffle` | — | Shuffle the upcoming queue |
| `!loop` | `!repeat` | Cycle loop mode (`Off` → `Track` → `Queue`) |
| `!remove <n>` | `!rm` | Remove track `#n` from the queue |
| `!bump <n>` | — | Move track `#n` to the front of the queue (plays next) |
| `!come` | `!join` | Move the bot into your current channel |
| `!leave` | `!dc` | Return the bot to its default channel |
| `!help` | `!h` | Print command list |

## Quick Start (Docker)

```bash
git clone https://github.com/adriandelicdesouza/ts-jukebox.git
cd ts-jukebox
TS_PASSWORD="your-server-password" docker compose up -d --build
```

### Service Controls & Daily 4:00 AM Restart

Use `scripts/ts-jukebox-ctl` (or `make`) to manage the always-on container and daily 4:00 AM restart cron job:

```bash
./scripts/ts-jukebox-ctl start             # Build and start in background (restart: unless-stopped)
./scripts/ts-jukebox-ctl stop              # Stop container
./scripts/ts-jukebox-ctl restart           # Restart now
./scripts/ts-jukebox-ctl status            # Show container + cron schedule status
./scripts/ts-jukebox-ctl logs              # Tail live logs
./scripts/ts-jukebox-ctl enable-schedule   # Enable daily 4:00 AM restart
./scripts/ts-jukebox-ctl disable-schedule  # Disable daily 4:00 AM restart
```

## Native Build

Requires Rust, `ffmpeg`, and `yt-dlp` in `PATH`:

```bash
cargo build --release
./target/release/ts-jukebox --address 127.0.0.1:9987 --password "your-server-password"
```

## Configuration

Every option can be passed as a CLI flag or environment variable:

| Flag | Env Var | Default | Description |
| --- | --- | --- | --- |
| `-a, --address` | `TS_ADDRESS` | `127.0.0.1:9987` | TeamSpeak server host or `host:port` |
| `-p, --password` | `TS_PASSWORD` | *(none)* | Optional server join password |
| `-n, --name` | `TS_NAME` | `ts-jukebox` | Bot display name |
| `-c, --channel` | `TS_CHANNEL` | *(default)* | Channel path/name to join on connect |
| `--channel-password` | `TS_CHANNEL_PASSWORD` | *(none)* | Optional channel password |
| `--identity-file` | `TS_IDENTITY_FILE` | `identity.txt` | Path to save/load bot identity |
| `--identity` | `TS_IDENTITY` | *(none)* | Raw identity string (overrides file) |
| `--prefix` | `TS_PREFIX` | `!` | Chat command prefix |
| `-v, --volume` | `TS_VOLUME` | `50` | Initial volume (`0`–`200`) |

## License

MIT
