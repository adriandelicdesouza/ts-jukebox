use rand::seq::SliceRandom;
use serde::Serialize;
use std::collections::VecDeque;

/// Metadata for a queued or playing track.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Track {
    pub title: String,
    pub webpage_url: String,
    pub duration_secs: Option<u64>,
    pub requested_by: String,
}

/// Format a duration in seconds as `m:ss` or `h:mm:ss`.
pub fn format_secs(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

impl Track {
    /// Format duration as `mm:ss` or `hh:mm:ss`, or `stream` if unknown.
    pub fn format_duration(&self) -> String {
        match self.duration_secs {
            Some(secs) => format_secs(secs),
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

    /// Insert tracks at the front of `upcoming`, keeping their relative order.
    /// The rest of the queue is left untouched.
    pub fn enqueue_front(&mut self, tracks: Vec<Track>) {
        for t in tracks.into_iter().rev() {
            self.upcoming.push_front(t);
        }
    }

    /// Move the 1-indexed upcoming track to the front of the queue.
    /// Returns the moved track, or `None` if the index is out of range.
    pub fn bump(&mut self, index_1_based: usize) -> Option<Track> {
        let idx = index_1_based.checked_sub(1)?;
        let track = self.upcoming.remove(idx)?;
        self.upcoming.push_front(track.clone());
        Some(track)
    }

    /// Total duration of upcoming tracks in seconds, plus the number of
    /// upcoming tracks whose duration is unknown (live streams, etc.).
    pub fn total_upcoming_secs(&self) -> (u64, usize) {
        self.upcoming.iter().fold((0u64, 0usize), |(total, unknown), t| {
            match t.duration_secs {
                Some(secs) => (total.saturating_add(secs), unknown),
                None => (total, unknown + 1),
            }
        })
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

    #[test]
    fn enqueue_front_keeps_rest_and_order() {
        let mut q = PlaybackQueue::default();
        q.enqueue(track("a"));
        q.enqueue(track("b"));
        q.enqueue_front(vec![track("x"), track("y")]);
        let titles: Vec<_> = q.upcoming.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, ["x", "y", "a", "b"]);
    }

    #[test]
    fn bump_moves_track_to_front_without_clearing() {
        let mut q = PlaybackQueue::default();
        q.enqueue(track("a"));
        q.enqueue(track("b"));
        q.enqueue(track("c"));
        assert_eq!(q.bump(3).unwrap().title, "c");
        let titles: Vec<_> = q.upcoming.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, ["c", "a", "b"]);
        assert_eq!(q.bump(1).unwrap().title, "c");
        assert_eq!(q.upcoming.len(), 3);
        assert!(q.bump(0).is_none());
        assert!(q.bump(4).is_none());
    }

    #[test]
    fn total_upcoming_sums_known_and_counts_unknown() {
        let mut q = PlaybackQueue::default();
        assert_eq!(q.total_upcoming_secs(), (0, 0));
        q.enqueue(track("a")); // 125s
        q.enqueue(Track { duration_secs: None, ..track("live") });
        q.enqueue(Track { duration_secs: Some(3600), ..track("long") });
        assert_eq!(q.total_upcoming_secs(), (3725, 1));
        assert_eq!(format_secs(3725), "1:02:05");
        assert_eq!(format_secs(125), "2:05");
    }
}
