//! Docking geometry: keep the standalone window glued into the host DAW's title strip.
//!
//! Pure, X11-free math plus the persisted offsets; `chrome.rs` does the window-system side
//! (finding the host window, following it, stacking, minimize). The dock keeps *fixed pixel gaps*
//! from the host's left and right edges rather than a ratio, because the host's strip does not scale:
//! its project tabs and window buttons stay the same size while the middle stretches.

/// A window rectangle in root (screen) coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    fn right(&self) -> i32 {
        self.x + self.w
    }
}

/// Distances from the host's left and right edges to ours while docked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DockOffsets {
    pub left: i32,
    pub right: i32,
}

/// How close (px) a dropped window's top must be to the host's top edge to dock.
const SNAP_DISTANCE: i32 = 16;

const DOCK_FILE: &str = "dock";

/// Decide, when a move ends, whether the window should dock into `host`'s top strip.
/// It docks when its top edge lands near the host's top and it lies within the host horizontally.
pub(crate) fn dock_on_release(win: Rect, host: Rect) -> Option<DockOffsets> {
    let near_top = (win.y - host.y).abs() <= SNAP_DISTANCE;
    let inside = win.x >= host.x - SNAP_DISTANCE && win.right() <= host.right() + SNAP_DISTANCE;
    (near_top && inside).then(|| offsets_for(win, host))
}

/// The offsets that reproduce `win`'s current horizontal placement inside `host`.
pub(crate) fn offsets_for(win: Rect, host: Rect) -> DockOffsets {
    DockOffsets {
        left: (win.x - host.x).max(0),
        right: (host.right() - win.right()).max(0),
    }
}

/// Where the docked window goes for a given host rectangle: flush with the host's top, the
/// remembered gaps on both sides, never narrower than `min_w`. Height is left to the caller.
pub(crate) fn docked_rect(host: Rect, offsets: DockOffsets, height: i32, min_w: i32) -> Rect {
    Rect {
        x: host.x + offsets.left,
        y: host.y,
        w: (host.w - offsets.left - offsets.right).max(min_w),
        h: height,
    }
}

/// Gaps that fit Bitwig's title strip at 1920 px wide: just right of the project tab, just left
/// of the window buttons. Used by the stick button until the user docks somewhere else.
pub(crate) const DEFAULT_OFFSETS: DockOffsets = DockOffsets {
    left: 86,
    right: 172,
};

/// The persisted dock: where it goes, and whether it is currently docked. The offsets are kept
/// while undocked so the stick button snaps back to the same place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Saved {
    pub offsets: DockOffsets,
    pub docked: bool,
}

/// The dock remembered from the last session, if any.
pub(crate) fn load() -> Option<Saved> {
    let path = crate::window_state::config_file(DOCK_FILE)?;
    parse(&std::fs::read_to_string(path).ok()?)
}

/// Remember the dock. Filesystem errors are ignored: GUI thread only.
pub(crate) fn save(saved: Saved) {
    let Some(path) = crate::window_state::config_file(DOCK_FILE) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, format(saved));
}

fn format(saved: Saved) -> String {
    let state = if saved.docked { "" } else { " undocked" };
    format!("{} {}{}\n", saved.offsets.left, saved.offsets.right, state)
}

/// `"left right"` is docked (the original format); a trailing `undocked` keeps the offsets only.
fn parse(text: &str) -> Option<Saved> {
    let mut fields = text.split_whitespace();
    let left: i32 = fields.next()?.parse().ok()?;
    let right: i32 = fields.next()?.parse().ok()?;
    let docked = match fields.next() {
        None => true,
        Some("undocked") => false,
        Some(_) => return None,
    };
    if fields.next().is_some() || left < 0 || right < 0 {
        return None;
    }
    Some(Saved {
        offsets: DockOffsets { left, right },
        docked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: Rect = Rect {
        x: 0,
        y: 0,
        w: 1920,
        h: 1080,
    };

    #[test]
    fn docks_when_dropped_on_the_host_top_strip() {
        let win = Rect {
            x: 86,
            y: 5,
            w: 1662,
            h: 28,
        };
        assert_eq!(
            dock_on_release(win, HOST),
            Some(DockOffsets {
                left: 86,
                right: 172
            })
        );
    }

    #[test]
    fn stays_free_when_dropped_away_from_the_top() {
        let win = Rect {
            x: 86,
            y: 300,
            w: 1662,
            h: 28,
        };
        assert_eq!(dock_on_release(win, HOST), None);
    }

    #[test]
    fn stays_free_when_dropped_mostly_outside_the_host() {
        let host = Rect {
            x: 500,
            y: 100,
            w: 800,
            h: 600,
        };
        let win = Rect {
            x: 50,
            y: 100,
            w: 600,
            h: 28,
        };
        assert_eq!(dock_on_release(win, host), None);
    }

    #[test]
    fn docked_window_keeps_edge_gaps_as_the_host_resizes() {
        let offsets = DockOffsets {
            left: 86,
            right: 172,
        };
        let moved = Rect {
            x: 200,
            y: 50,
            w: 1400,
            h: 900,
        };
        assert_eq!(
            docked_rect(moved, offsets, 28, 560),
            Rect {
                x: 286,
                y: 50,
                w: 1142,
                h: 28
            }
        );
    }

    #[test]
    fn docked_window_never_shrinks_below_its_minimum_width() {
        let offsets = DockOffsets {
            left: 86,
            right: 172,
        };
        let tiny = Rect {
            x: 0,
            y: 0,
            w: 600,
            h: 400,
        };
        assert_eq!(docked_rect(tiny, offsets, 28, 560).w, 560);
    }

    #[test]
    fn parses_saved_offsets() {
        let offsets = DockOffsets {
            left: 86,
            right: 172,
        };
        assert_eq!(
            parse("86 172\n"),
            Some(Saved {
                offsets,
                docked: true
            })
        );
        assert_eq!(
            parse("86 172 undocked\n"),
            Some(Saved {
                offsets,
                docked: false
            })
        );
        assert_eq!(parse("86"), None);
        assert_eq!(parse("-1 5"), None);
        assert_eq!(parse("1 2 3"), None);
        assert_eq!(parse("1 2 undocked extra"), None);
    }

    #[test]
    fn saved_dock_round_trips() {
        for docked in [true, false] {
            let saved = Saved {
                offsets: DockOffsets {
                    left: 112,
                    right: 172,
                },
                docked,
            };
            assert_eq!(parse(&format(saved)), Some(saved));
        }
    }
}
