//! Track which built-in players are still visible to the audio owner.
use super::{stream, InlineRaster, Player};
use std::sync::{Arc, Weak};

/// One tracker per owning window, shared across all its panes. Mirrors must
/// never mark players or revoke their leases. Keys identify stable panes or
/// sessions. Use `()` for a single group.
///
/// Call [`Self::mark`] for each visible stream being sampled, then
/// [`Self::finish_frame`] once after the entire window has been traversed.
/// Call [`Self::discard_frame`] instead for a discarded UI pass. Use
/// [`Self::hold`] when a pane still displays a retained frame. A hidden
/// stream silences its device until the visible owner samples it again.
/// Dropping the tracker permanently releases the remaining visible leases.
pub struct VisibleStreamAudio<K> {
    players: Vec<VisiblePlayer<K>>,
}

struct VisiblePlayer<K> {
    player: Weak<Player>,
    // mark() appends new panes. Only the prefix from the last completed
    // pass can still be on screen when an attempted redraw is discarded.
    painted: usize,
    panes: Vec<(K, bool)>,
}

impl<K> Default for VisibleStreamAudio<K> {
    fn default() -> Self {
        Self {
            players: Vec::new(),
        }
    }
}

impl<K: Eq> VisibleStreamAudio<K> {
    /// Whether the window has no players to track, including pending marks.
    pub fn is_empty(&self) -> bool {
        self.players.is_empty()
    }

    /// Record visibility only. Sampling as owner grants or renews the lease.
    pub fn mark(&mut self, key: K, raster: &InlineRaster) {
        let Some(stream) = stream(raster).filter(|s| s.info.has_audio) else {
            return;
        };
        // Identical placement IDs can refer to unrelated decoders. A weak
        // pointer distinguishes those lifetimes without pinning frame data.
        let player = &stream.player;
        if let Some(entry) = self
            .players
            .iter_mut()
            .find(|entry| entry.player.as_ptr() == Arc::as_ptr(player))
        {
            if let Some((_, visible)) = entry.panes.iter_mut().find(|(k, _)| k == &key) {
                *visible = true;
            } else {
                entry.panes.push((key, true));
            }
        } else {
            self.players.push(VisiblePlayer {
                player: Arc::downgrade(player),
                painted: 0,
                panes: vec![(key, true)],
            });
        }
    }

    /// Keep the previously painted streams for a still-visible pane. This
    /// does not renew a lease or extend the normal decoder watchdog.
    pub fn hold(&mut self, key: &K) {
        for entry in &mut self.players {
            if let Some((_, visible)) = entry.panes[..entry.painted]
                .iter_mut()
                .find(|(k, _)| k == key)
            {
                *visible = true;
            }
        }
    }

    /// Clear visibility marks after an incomplete pass. Track even newly
    /// sampled players until the next complete pass can decide their fate.
    pub fn discard_frame(&mut self) {
        self.players.retain_mut(|entry| {
            entry.panes.truncate(entry.painted);
            for (_, visible) in &mut entry.panes {
                *visible = false;
            }
            entry.player.strong_count() != 0
        });
    }

    /// Revoke sound only when the last visible placement disappears.
    pub fn finish_frame(&mut self) {
        self.players.retain_mut(|entry| {
            entry
                .panes
                .retain_mut(|(_, visible)| std::mem::take(visible));
            entry.painted = entry.panes.len();
            if entry.panes.is_empty() {
                if let Some(player) = entry.player.upgrade() {
                    player.suspend_audio();
                }
                false
            } else {
                entry.player.strong_count() != 0
            }
        });
    }
}

impl<K> Drop for VisibleStreamAudio<K> {
    fn drop(&mut self) {
        for entry in &self.players {
            if let Some(player) = entry.player.upgrade() {
                player.stop_audio();
            }
        }
    }
}
