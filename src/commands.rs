/// Parsed chat command from a TeamSpeak user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Play(String),
    Skip,
    Stop,
    Pause,
    Resume,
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
        "skip" | "s" | "next" => Some(Command::Skip),
        "stop" => Some(Command::Stop),
        "pause" => Some(Command::Pause),
        "resume" | "unpause" => Some(Command::Resume),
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

/// Format the help message for chat.
pub fn help_text(prefix: &str) -> String {
    format!(
        "ts-jukebox commands:\n\
        {p}play <url|search> (or {p}p) - Play or queue YouTube audio\n\
        {p}skip (or {p}s) - Skip current track\n\
        {p}pause / {p}resume - Pause or resume playback\n\
        {p}stop - Stop playback and clear queue\n\
        {p}queue (or {p}q) - Show upcoming tracks\n\
        {p}now (or {p}np) - Show currently playing track\n\
        {p}vol [0-200] - Get or set volume\n\
        {p}shuffle - Shuffle the queue\n\
        {p}loop - Cycle loop mode (Off -> Track -> Queue)\n\
        {p}remove <n> - Remove track #n from queue\n\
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
    fn parses_remove_1_indexed() {
        assert_eq!(parse_command("!", "!rm 0"), None);
        assert_eq!(parse_command("!", "!remove 2"), Some(Command::Remove(2)));
    }
}
