use rand::seq::SliceRandom;
use std::collections::VecDeque;

/// Metadata for a queued or playing track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub title: String,
    pub webpage_url: String,
    pub duration_secs: Option<u64>,
    pub requested_by: String,
}

impl Track {
    /// Format duration as `mm:ss` or `hh:mm:ss`, or `live` if unknown.
    pub fn format_duration(&self) -> String {
        match self.duration_secs {
            Some(secs) => {
                let h = secs / 3600;
                let m = (secs % 3600) / 60;
                let s = secs % 60;
                if h > 0 {
                    format!("{h}:{m:02}:{s:02}")
                } else {
                    format!("{m}:{s:02}")
                }
            }
            None => "stream".to_string(),
        }
    }
}

/// Repeat mode for playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LoopMode {
    #[default]
    Off,
    Track,
    Queue,
}

impl LoopMode {
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Track,
            Self::Track => Self::Queue,
            Self::Queue => Self::Off,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Track => "Track",
            Self::Queue => "Queue",
        }
    }
}

/// Thread-safe-friendly playback queue state.
#[derive(Debug, Default)]
pub struct PlaybackQueue {
    pub current: Option<Track>,
    pub upcoming: VecDeque<Track>,
    pub loop_mode: LoopMode,
}

impl PlaybackQueue {
    pub fn enqueue(&mut self, track: Track) {
        self.upcoming.push_back(track);
    }

    /// Advance to the next track respecting [`LoopMode`].
    pub fn advance(&mut self) -> Option<Track> {
        match self.loop_mode {
            LoopMode::Track => {
                if let Some(cur) = self.current.clone() {
                    return Some(cur);
                }
            }
            LoopMode::Queue => {
                if let Some(cur) = self.current.take() {
                    self.upcoming.push_back(cur);
                }
            }
            LoopMode::Off => {
                self.current = None;
            }
        }

        let next = self.upcoming.pop_front();
        self.current = next.clone();
        next
    }

    /// Force skip regardless of [`LoopMode::Track`].
    pub fn skip(&mut self) -> Option<Track> {
        if self.loop_mode == LoopMode::Queue {
            if let Some(cur) = self.current.take() {
                self.upcoming.push_back(cur);
            }
        } else {
            self.current = None;
        }
        let next = self.upcoming.pop_front();
        self.current = next.clone();
        next
    }

    pub fn clear(&mut self) {
        self.current = None;
        self.upcoming.clear();
    }

    pub fn shuffle(&mut self) {
        let mut items: Vec<Track> = self.upcoming.drain(..).collect();
        let mut rng = rand::rng();
        items.shuffle(&mut rng);
        self.upcoming.extend(items);
    }

    /// Remove 1-indexed track from upcoming queue.
    pub fn remove(&mut self, index_1_based: usize) -> Option<Track> {
        let idx = index_1_based.checked_sub(1)?;
        self.upcoming.remove(idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(name: &str) -> Track {
        Track {
            title: name.into(),
            webpage_url: format!("https://youtu.be/{name}"),
            duration_secs: Some(125),
            requested_by: "tester".into(),
        }
    }

    #[test]
    fn fifo_and_loop_modes() {
        let mut q = PlaybackQueue::default();
        q.enqueue(track("a"));
        q.enqueue(track("b"));

        assert_eq!(q.advance().unwrap().title, "a");
        q.loop_mode = LoopMode::Track;
        assert_eq!(q.advance().unwrap().title, "a");
        assert_eq!(q.skip().unwrap().title, "b");

        q.loop_mode = LoopMode::Queue;
        assert_eq!(q.advance().unwrap().title, "b");
    }

    #[test]
    fn remove_and_duration_format() {
        let mut q = PlaybackQueue::default();
        q.enqueue(track("one"));
        q.enqueue(track("two"));
        let removed = q.remove(2).unwrap();
        assert_eq!(removed.title, "two");
        assert_eq!(removed.format_duration(), "2:05");
        assert_eq!(q.remove(5), None);
    }
}
