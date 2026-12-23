use crate::queue::format_secs;

/// Target position for a seek command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeekTarget {
    /// Absolute timestamp in seconds from the start of the track.
    Absolute(u64),
    /// Relative offset in seconds from the current playback position.
    Relative(i64),
}

/// Parsed chat command from a TeamSpeak user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Play(String),
    PlayNext(String),
    Bump(usize),
    Skip,
    Stop,
    Pause,
    Resume,
    Seek(SeekTarget),
    Queue,
    NowPlaying,
    Volume(Option<u16>),
    Come,
    Leave,
    Shuffle,
    Loop,
    Remove(usize),
    Help,
}

/// Parse a raw chat message into a [`Command`] if it starts with `prefix`.
pub fn parse_command(prefix: &str, raw: &str) -> Option<Command> {
    let trimmed = raw.trim();
    let rest = trimmed.strip_prefix(prefix)?;
    let mut parts = rest.splitn(2, char::is_whitespace);
    let cmd = parts.next()?.to_lowercase();
    let arg = parts.next().map(str::trim).unwrap_or("");

    match cmd.as_str() {
        "play" | "p" => (!arg.is_empty()).then(|| Command::Play(arg.to_string())),
        "playnext" | "pn" => (!arg.is_empty()).then(|| Command::PlayNext(arg.to_string())),
        "bump" => arg.parse::<usize>().ok().filter(|&i| i > 0).map(Command::Bump),
        "skip" | "s" | "next" => Some(Command::Skip),
        "stop" => Some(Command::Stop),
        "pause" => Some(Command::Pause),
        "resume" | "unpause" => Some(Command::Resume),
        "seek" | "jump" => parse_seek_arg(arg).map(Command::Seek),
        "ff" | "fwd" | "forward" => parse_relative_seek(arg, 1, 10).map(Command::Seek),
        "rw" | "rew" | "rewind" => parse_relative_seek(arg, -1, 10).map(Command::Seek),
        "queue" | "q" => Some(Command::Queue),
        "now" | "np" | "playing" => Some(Command::NowPlaying),
        "vol" | "volume" => {
            if arg.is_empty() {
                Some(Command::Volume(None))
            } else if let Ok(v) = arg.parse::<u16>() {
                Some(Command::Volume(Some(v.min(200))))
            } else {
                None
            }
        }
        "come" | "join" => Some(Command::Come),
        "leave" | "dc" => Some(Command::Leave),
        "shuffle" => Some(Command::Shuffle),
        "loop" | "repeat" => Some(Command::Loop),
        "remove" | "rm" => arg.parse::<usize>().ok().filter(|&i| i > 0).map(Command::Remove),
        "help" | "h" => Some(Command::Help),
        _ => None,
    }
}

/// Parse a seek argument: `mm:ss`, `hh:mm:ss`, `90`, `90s`, or `+10`/`-10`/`+1:30`/`-30s`.
pub fn parse_seek_arg(raw: &str) -> Option<SeekTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('+') {
        let secs = parse_duration_secs(rest.trim())?;
        let delta = i64::try_from(secs).ok()?;
        return Some(SeekTarget::Relative(delta));
    }
    if let Some(rest) = trimmed.strip_prefix('-') {
        let secs = parse_duration_secs(rest.trim())?;
        let delta = i64::try_from(secs).ok()?;
        return Some(SeekTarget::Relative(-delta));
    }
    parse_duration_secs(trimmed).map(SeekTarget::Absolute)
}

fn parse_relative_seek(raw: &str, sign: i64, default_secs: i64) -> Option<SeekTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some(SeekTarget::Relative(sign * default_secs));
    }
    let stripped = trimmed
        .strip_prefix('+')
        .or_else(|| trimmed.strip_prefix('-'))
        .unwrap_or(trimmed)
        .trim();
    let secs = parse_duration_secs(stripped)?;
    let delta = i64::try_from(secs).ok()?;
    Some(SeekTarget::Relative(sign * delta))
}

fn parse_duration_secs(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains(':') {
        let parts: Vec<&str> = trimmed.split(':').collect();
        match parts.as_slice() {
            [m, s] => {
                let mins = m.parse::<u64>().ok()?;
                let secs = s.parse::<u64>().ok()?;
                if secs >= 60 {
                    return None;
                }
                mins.checked_mul(60)?.checked_add(secs)
            }
            [h, m, s] => {
                let hours = h.parse::<u64>().ok()?;
                let mins = m.parse::<u64>().ok()?;
                let secs = s.parse::<u64>().ok()?;
                if mins >= 60 || secs >= 60 {
                    return None;
                }
                hours
                    .checked_mul(3600)?
                    .checked_add(mins.checked_mul(60)?)?
                    .checked_add(secs)
            }
            _ => None,
        }
    } else {
        let num = trimmed
            .strip_suffix('s')
            .or_else(|| trimmed.strip_suffix('S'))
            .unwrap_or(trimmed)
            .trim();
        num.parse::<u64>().ok()
    }
}

/// Resolve a [`SeekTarget`] against the current position and optional track duration.
pub fn resolve_seek_position(
    current_secs: u64,
    duration_secs: Option<u64>,
    target: SeekTarget,
) -> Result<u64, String> {
    match target {
        SeekTarget::Absolute(secs) => {
            if let Some(dur) = duration_secs {
                if dur > 0 && secs >= dur {
                    return Err(format!(
                        "Seek position {} exceeds track duration ({}).",
                        format_secs(secs),
                        format_secs(dur)
                    ));
                }
            }
            Ok(secs)
        }
        SeekTarget::Relative(delta) => {
            let raw = (current_secs as i64).saturating_add(delta).max(0) as u64;
            if let Some(dur) = duration_secs {
                if dur > 0 && raw >= dur {
                    return Ok(dur - 1);
                }
            }
            Ok(raw)
        }
    }
}

/// Format the help message for chat.
pub fn help_text(prefix: &str) -> String {
    format!(
        "ts-jukebox commands:\n\
        {p}play <url|search> (or {p}p) - Play or queue YouTube audio\n\
        {p}playnext <url|search> (or {p}pn) - Queue audio to play right after the current track\n\
        {p}skip (or {p}s) - Skip current track\n\
        {p}pause / {p}resume - Pause or resume playback\n\
        {p}seek <time|+sec|-sec> - Jump to timestamp (e.g. 1:30, 90, +10, -30s)\n\
        {p}ff [sec] / {p}rw [sec] - Seek forward or backward (default 10s)\n\
        {p}stop - Stop playback and clear queue\n\
        {p}queue (or {p}q) - Show upcoming tracks\n\
        {p}now (or {p}np) - Show currently playing track\n\
        {p}vol [0-200] - Get or set volume\n\
        {p}shuffle - Shuffle the queue\n\
        {p}loop - Cycle loop mode (Off -> Track -> Queue)\n\
        {p}remove <n> - Remove track #n from queue\n\
        {p}bump <n> - Move track #n to the front of the queue\n\
        {p}come / {p}leave - Move bot to your channel or default channel",
        p = prefix
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_play_and_aliases() {
        assert_eq!(
            parse_command("!", "!play https://youtu.be/abc"),
            Some(Command::Play("https://youtu.be/abc".into()))
        );
        assert_eq!(
            parse_command("!", "  !p  lofi hip hop  "),
            Some(Command::Play("lofi hip hop".into()))
        );
        assert_eq!(parse_command("!", "!play"), None);
    }

    #[test]
    fn parses_volume_clamped() {
        assert_eq!(parse_command("!", "!vol"), Some(Command::Volume(None)));
        assert_eq!(parse_command("!", "!vol 75"), Some(Command::Volume(Some(75))));
        assert_eq!(parse_command("!", "!volume 999"), Some(Command::Volume(Some(200))));
        assert_eq!(parse_command("!", "!vol abc"), None);
    }

    #[test]
    fn ignores_non_commands() {
        assert_eq!(parse_command("!", "hello world"), None);
        assert_eq!(parse_command("?", "!skip"), None);
        assert_eq!(parse_command("?", "?skip"), Some(Command::Skip));
    }

    #[test]
    fn parses_playnext_and_bump() {
        assert_eq!(
            parse_command("!", "!playnext https://youtu.be/abc"),
            Some(Command::PlayNext("https://youtu.be/abc".into()))
        );
        assert_eq!(
            parse_command("!", "!pn  lofi  "),
            Some(Command::PlayNext("lofi".into()))
        );
        assert_eq!(parse_command("!", "!playnext"), None);
        assert_eq!(parse_command("!", "!bump 3"), Some(Command::Bump(3)));
        assert_eq!(parse_command("!", "!bump 0"), None);
        assert_eq!(parse_command("!", "!bump"), None);
        assert_eq!(parse_command("!", "!bump x"), None);
    }

    #[test]
    fn help_lists_playnext_and_bump() {
        let help = help_text("!");
        assert!(help.contains("!playnext"));
        assert!(help.contains("!bump <n>"));
    }

    #[test]
    fn parses_remove_1_indexed() {
        assert_eq!(parse_command("!", "!rm 0"), None);
        assert_eq!(parse_command("!", "!remove 2"), Some(Command::Remove(2)));
    }

    #[test]
    fn parses_seek_and_ff_rw_commands() {
        assert_eq!(
            parse_command("!", "!seek 1:30"),
            Some(Command::Seek(SeekTarget::Absolute(90)))
        );
        assert_eq!(
            parse_command("!", "!seek 1:02:03"),
            Some(Command::Seek(SeekTarget::Absolute(3723)))
        );
        assert_eq!(
            parse_command("!", "!seek 45s"),
            Some(Command::Seek(SeekTarget::Absolute(45)))
        );
        assert_eq!(
            parse_command("!", "!seek +10"),
            Some(Command::Seek(SeekTarget::Relative(10)))
        );
        assert_eq!(
            parse_command("!", "!seek -30s"),
            Some(Command::Seek(SeekTarget::Relative(-30)))
        );
        assert_eq!(
            parse_command("!", "!seek +1:30"),
            Some(Command::Seek(SeekTarget::Relative(90)))
        );
        assert_eq!(
            parse_command("!", "!ff"),
            Some(Command::Seek(SeekTarget::Relative(10)))
        );
        assert_eq!(
            parse_command("!", "!ff 30"),
            Some(Command::Seek(SeekTarget::Relative(30)))
        );
        assert_eq!(
            parse_command("!", "!rw"),
            Some(Command::Seek(SeekTarget::Relative(-10)))
        );
        assert_eq!(
            parse_command("!", "!rw 30s"),
            Some(Command::Seek(SeekTarget::Relative(-30)))
        );
        assert_eq!(parse_command("!", "!seek"), None);
        assert_eq!(parse_command("!", "!seek 1:75"), None);
        assert_eq!(parse_command("!", "!seek abc"), None);
    }

    #[test]
    fn resolves_seek_positions_and_bounds() {
        assert_eq!(
            resolve_seek_position(20, Some(180), SeekTarget::Relative(-30)),
            Ok(0)
        );
        assert_eq!(
            resolve_seek_position(175, Some(180), SeekTarget::Relative(10)),
            Ok(179)
        );
        assert!(resolve_seek_position(20, Some(180), SeekTarget::Absolute(180)).is_err());
        assert_eq!(
            resolve_seek_position(20, Some(180), SeekTarget::Absolute(90)),
            Ok(90)
        );
    }
}
