//! Frameless window chrome for the standalone build.
//!
//! The standalone runs two X11 windows: the outer top-level window (owned by
//! nih-plug's standalone wrapper) and the egui child window inside it. Everything
//! here targets the *outer* window, whose id we get from nih_plug_egui once the
//! editor is spawned.
//!
//! * `attach`     — strip the WM decorations (`_MOTIF_WM_HINTS`), restore app size
//! * `minimize`   — ICCCM `WM_CHANGE_STATE` -> `IconicState`
//! * `begin_move` — start a drag; `pump_move` follows the pointer until release
//! * `pump_dock`  — while docked, follow the host DAW (Bitwig) window: dropping the window on
//!   Bitwig's top strip docks it (`dock.rs` holds the geometry), dragging it away undocks it.
//!   Docked, it is Bitwig's transient (stacked just above Bitwig, not above every app) and
//!   minimizes/restores with it.
//!
//! The drag moves the window ourselves instead of asking the WM through
//! `_NET_WM_MOVERESIZE`: KWin rejects that request when the press is not a
//! trusted input event (which is also why it could not be verified with
//! synthetic input), whereas a self-driven move behaves the same to the user.
//!
//! This module is standalone-only: `attach` returns early unless [`crate::is_standalone()`], which
//! leaves the chrome store empty and every other entry point inert. Inside a host the window id we
//! are handed belongs to the DAW, and taking it over would strip the host's decorations and move
//! its window. Every entry point is also a no-op on a non-X11 platform, so the GUI never depends on
//! this module succeeding.

#[cfg(target_os = "linux")]
pub use imp::{
    attach, begin_move, begin_resize, ensure_min_height, is_docked, minimize, pump_dock, pump_move,
    pump_resize, quit, set_always_on_top, toggle_dock,
};

/// Which grab strip started a resize: the edge that follows the pointer. The opposite edge
/// stays put; the bottom edge always follows the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeEdge {
    Left,
    Right,
}

/// What a stick/unstick request did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockToggle {
    Docked,
    Undocked,
    /// No Bitwig window to stick to (or no X11 window of our own).
    HostNotFound,
}

/// Anything that is not X11 (or not supported) gets no-ops.
#[cfg(not(target_os = "linux"))]
mod imp {
    pub fn attach(_window: u32, _width: u32, _height: u32) {}
    pub fn minimize() {}
    pub fn quit() {
        if crate::is_standalone() {
            std::process::exit(0);
        }
    }
    pub fn begin_move() {}
    pub fn pump_move() {}
    pub fn begin_resize(_edge: super::ResizeEdge) {}
    pub fn pump_resize() {}
    pub fn pump_dock() {}
    pub fn is_docked() -> bool {
        false
    }
    pub fn toggle_dock() -> super::DockToggle {
        super::DockToggle::HostNotFound
    }
    pub fn set_always_on_top(_on_top: bool) {}
    pub fn ensure_min_height(_min_h: Option<u32>) {}
}

#[cfg(target_os = "linux")]
mod imp {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, EventMask,
        KeyButMask, PropMode, Window,
    };
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    use super::{DockToggle, ResizeEdge};
    use crate::dock::{self, DockOffsets, Rect};

    struct Chrome {
        conn: RustConnection,
        root: Window,
        window: Window,
    }

    /// A drag in progress, in root coordinates.
    #[derive(Clone, Copy)]
    struct MoveState {
        pointer: (i32, i32),
        window: (i32, i32),
        applied: (i32, i32),
    }

    /// A resize in progress, in root coordinates. Dragging the left edge keeps the right edge
    /// put, so `x` moves with the width.
    #[derive(Clone, Copy)]
    struct ResizeState {
        edge: ResizeEdge,
        pointer: (i32, i32),
        x: i32,
        size: (u32, u32),
        applied: (i32, u32, u32),
    }

    /// Keep the window usable: the side panel plus a workable waveform. The height
    /// floor is low on purpose — the panel drops to a single row of controls.
    const MIN_W: i32 = crate::window_state::MIN_WINDOW_SIZE.0 as i32;
    const MIN_H: i32 = crate::window_state::MIN_WINDOW_SIZE.1 as i32;

    static CHROME: Mutex<Option<Chrome>> = Mutex::new(None);
    static MOVE: Mutex<Option<MoveState>> = Mutex::new(None);
    static RESIZE: Mutex<Option<ResizeState>> = Mutex::new(None);
    static MENU_EXPANDED_FROM: Mutex<Option<u32>> = Mutex::new(None);
    /// The user's Always-on-Top choice. Docked, the window stacks with the host instead.
    static ALWAYS_ON_TOP: Mutex<bool> = Mutex::new(true);
    static DOCK: Mutex<DockState> = Mutex::new(DockState::new());

    /// The host DAW we dock into, matched on its top-level window.
    const HOST_WM_CLASS: &[u8] = b"com.bitwig.BitwigStudio";
    const HOST_TITLE_PREFIX: &[u8] = b"Bitwig Studio";
    /// How long the host must stay minimized, with us still showing, before we treat ourselves
    /// as shown on our own. Covers the WM minimizing us a moment after the host.
    const HOST_DOWN_GRACE: Duration = Duration::from_millis(500);
    /// How often to look for the host while docked but it is not (yet) running.
    const HOST_SEARCH_INTERVAL: Duration = Duration::from_secs(1);
    /// ICCCM WM_STATE value for a minimized window.
    const ICONIC_STATE: u32 = 3;

    struct DockState {
        /// Read from disk on the first pump.
        loaded: bool,
        /// `Some` while docked (possibly waiting for the host to appear).
        offsets: Option<DockOffsets>,
        /// Where the stick button docks: the last dock, kept while undocked.
        last_offsets: DockOffsets,
        /// Our free-floating geometry from just before docking, for the unstick button.
        free_rect: Option<Rect>,
        /// The host window we currently follow.
        host: Option<Window>,
        last_search: Option<Instant>,
        /// The host our `WM_TRANSIENT_FOR` currently points at.
        linked_to: Option<Window>,
        /// When the host was first seen minimized (cleared once it is back up).
        host_down_since: Option<Instant>,
    }

    impl DockState {
        const fn new() -> Self {
            Self {
                loaded: false,
                offsets: None,
                last_offsets: dock::DEFAULT_OFFSETS,
                free_rect: None,
                host: None,
                last_search: None,
                linked_to: None,
                host_down_since: None,
            }
        }
    }

    fn intern(conn: &RustConnection, name: &[u8]) -> Option<u32> {
        conn.intern_atom(false, name)
            .ok()?
            .reply()
            .ok()
            .map(|reply| reply.atom)
    }

    fn with_chrome<R>(f: impl FnOnce(&Chrome) -> R) -> Option<R> {
        let guard = CHROME.lock().ok()?;
        guard.as_ref().map(f)
    }

    fn pointer_position(chrome: &Chrome) -> Option<(i32, i32)> {
        let reply = chrome.conn.query_pointer(chrome.root).ok()?.reply().ok()?;
        Some((reply.root_x as i32, reply.root_y as i32))
    }

    /// Pointer position in root coordinates plus whether the left button is down.
    fn pointer_state(chrome: &Chrome) -> Option<((i32, i32), bool)> {
        let reply = chrome.conn.query_pointer(chrome.root).ok()?.reply().ok()?;
        Some((
            (reply.root_x as i32, reply.root_y as i32),
            reply.mask.contains(KeyButMask::BUTTON1),
        ))
    }

    /// Strip the window-manager decorations and remember the connection.
    /// Safe to call every frame: it returns immediately once this window is attached.
    pub fn attach(window: u32, width: u32, height: u32) {
        // Only the standalone owns the window it draws into.
        if !crate::is_standalone() {
            return;
        }
        if let Ok(guard) = CHROME.lock() {
            if let Some(chrome) = guard.as_ref() {
                if chrome.window == window {
                    return;
                }
            }
        }
        let Ok((conn, screen_num)) = x11rb::connect(None) else {
            return;
        };
        let root = conn.setup().roots[screen_num].root;

        // _MOTIF_WM_HINTS: flags = MWM_HINTS_DECORATIONS (2), decorations = 0
        if let Some(motif) = intern(&conn, b"_MOTIF_WM_HINTS") {
            let _ = conn.change_property32(
                PropMode::REPLACE,
                window,
                motif,
                motif,
                &[2u32, 0, 0, 0, 0],
            );
        }
        // KWin hands the titlebar's space back to the client when the decorations go
        // away, which would leave the window taller than the layout asks for. Put it
        // back to the app's own size; the egui child follows via the resize hook.
        let _ = conn.configure_window(
            window,
            &ConfigureWindowAux::new().width(width).height(height),
        );
        let _ = conn.flush();

        if let Ok(mut slot) = CHROME.lock() {
            *slot = Some(Chrome { conn, root, window });
        }
        let on_top = ALWAYS_ON_TOP.lock().map(|g| *g).unwrap_or(true);
        set_always_on_top(on_top);
    }

    fn send_client_message(chrome: &Chrome, message_type: u32, data: [u32; 5]) {
        let event = ClientMessageEvent::new(32, chrome.window, message_type, data);
        let _ = chrome.conn.send_event(
            false,
            chrome.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        );
        let _ = chrome.conn.flush();
    }

    /// Set or clear the user's Always on Top preference. While docked the window stays
    /// stacked with the host instead, and the preference applies again after undocking.
    pub fn set_always_on_top(on_top: bool) {
        if let Ok(mut pref) = ALWAYS_ON_TOP.lock() {
            *pref = on_top;
        }
        let linked = DOCK.lock().map(|d| d.linked_to.is_some()).unwrap_or(false);
        with_chrome(|chrome| send_above(chrome, on_top && !linked));
    }

    /// Set or clear the EWMH _NET_WM_STATE_ABOVE flag.
    fn send_above(chrome: &Chrome, on_top: bool) {
        {
            let Some(net_wm_state) = intern(&chrome.conn, b"_NET_WM_STATE") else {
                return;
            };
            let Some(net_wm_state_above) = intern(&chrome.conn, b"_NET_WM_STATE_ABOVE") else {
                return;
            };
            // _NET_WM_STATE action: 0 = _NET_WM_STATE_REMOVE, 1 = _NET_WM_STATE_ADD
            let action = if on_top { 1u32 } else { 0u32 };
            send_client_message(chrome, net_wm_state, [action, net_wm_state_above, 0, 1, 0]);
        }
    }

    /// Temporarily expand the window downward when  is  and the
    /// current window height is smaller than , then restore the original
    /// compact height when  becomes .
    pub fn ensure_min_height(min_h: Option<u32>) {
        with_chrome(|chrome| match min_h {
            Some(req_h) => {
                let already_checked = MENU_EXPANDED_FROM
                    .lock()
                    .ok()
                    .map(|g| g.is_some())
                    .unwrap_or(false);
                if already_checked {
                    return;
                }
                let Ok(cookie) = chrome.conn.get_geometry(chrome.window) else {
                    return;
                };
                let Ok(geom) = cookie.reply() else {
                    return;
                };
                let cur_h = geom.height as u32;
                if cur_h < req_h {
                    if let Ok(mut slot) = MENU_EXPANDED_FROM.lock() {
                        *slot = Some(cur_h);
                    }
                    let _ = chrome
                        .conn
                        .configure_window(chrome.window, &ConfigureWindowAux::new().height(req_h));
                    let _ = chrome.conn.flush();
                } else if let Ok(mut slot) = MENU_EXPANDED_FROM.lock() {
                    // Mark as checked with cur_h so we don't query geometry every frame while open
                    *slot = Some(cur_h);
                }
            }
            None => {
                let prev = MENU_EXPANDED_FROM.lock().ok().and_then(|mut g| g.take());
                if let Some(orig_h) = prev {
                    let Ok(cookie) = chrome.conn.get_geometry(chrome.window) else {
                        return;
                    };
                    let Ok(geom) = cookie.reply() else {
                        return;
                    };
                    if (geom.height as u32) != orig_h {
                        let _ = chrome.conn.configure_window(
                            chrome.window,
                            &ConfigureWindowAux::new().height(orig_h),
                        );
                        let _ = chrome.conn.flush();
                    }
                }
            }
        });
    }

    /// ICCCM minimize: ask the WM to iconify the window.
    pub fn minimize() {
        with_chrome(|chrome| {
            let Some(wm_change_state) = intern(&chrome.conn, b"WM_CHANGE_STATE") else {
                return;
            };
            send_client_message(chrome, wm_change_state, [ICONIC_STATE, 0, 0, 0, 0]);
        });
    }

    /// Quit the standalone app. The frameless window has no title-bar close button, so this is the
    /// app's own. It exits the process directly rather than sending ourselves `WM_DELETE_WINDOW`:
    /// nih-plug's standalone close path panics on a re-entrant borrow in `shutdown_audio_and_jack`
    /// and can leave the process running without a window. Nothing needs flushing: the window size
    /// and dock are saved as they change, and PipeWire drops our links when the client goes away.
    /// Never does anything inside a host: exiting there would take the DAW down with us.
    pub fn quit() {
        if crate::is_standalone() {
            std::process::exit(0);
        }
    }

    /// Remember where the pointer and the window were when the drag started.
    pub fn begin_move() {
        if let Ok(guard) = RESIZE.lock() {
            if guard.is_some() {
                // Never start moving the window while a resize is active.
                return;
            }
        }
        if let Ok(guard) = MOVE.lock() {
            if guard.is_some() {
                // A second draggable zone starting mid-drag must not re-base the anchor.
                return;
            }
        }
        with_chrome(|chrome| {
            let Some(pointer) = pointer_position(chrome) else {
                return;
            };
            let Ok(origin) = chrome
                .conn
                .translate_coordinates(chrome.window, chrome.root, 0, 0)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .ok_or(())
            else {
                return;
            };
            if let Ok(mut slot) = MOVE.lock() {
                *slot = Some(MoveState {
                    pointer,
                    window: (origin.dst_x as i32, origin.dst_y as i32),
                    applied: (origin.dst_x as i32, origin.dst_y as i32),
                });
            }
        });
    }

    /// Remember where the pointer and the window size were when the grip was pressed.
    pub fn begin_resize(edge: ResizeEdge) {
        if let Ok(mut exp) = MENU_EXPANDED_FROM.lock() {
            *exp = None;
        }
        if let Ok(mut move_slot) = MOVE.lock() {
            // Cancel any move that panel_bg_drag may have started in the same frame.
            *move_slot = None;
        }
        if let Ok(guard) = RESIZE.lock() {
            if guard.is_some() {
                return;
            }
        }
        with_chrome(|chrome| {
            let Some(pointer) = pointer_position(chrome) else {
                return;
            };
            let Ok(cookie) = chrome.conn.get_geometry(chrome.window) else {
                return;
            };
            let Ok(geometry) = cookie.reply() else {
                return;
            };
            let Some(origin) = chrome
                .conn
                .translate_coordinates(chrome.window, chrome.root, 0, 0)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
            else {
                return;
            };
            let x = origin.dst_x as i32;
            let size = (geometry.width as u32, geometry.height as u32);
            if let Ok(mut slot) = RESIZE.lock() {
                *slot = Some(ResizeState {
                    edge,
                    pointer,
                    x,
                    size,
                    applied: (x, size.0, size.1),
                });
            }
        });
    }

    /// Follow the pointer while a grab strip is held: its edge and the bottom edge follow the
    /// pointer; the top and the opposite edge stay put.
    pub fn pump_resize() {
        let mut state = match RESIZE.lock() {
            Ok(guard) => match *guard {
                Some(state) => state,
                None => return,
            },
            Err(_) => return,
        };

        with_chrome(|chrome| {
            let Some((pointer, down)) = pointer_state(chrome) else {
                return;
            };
            let dx = pointer.0 - state.pointer.0;
            let width = match state.edge {
                ResizeEdge::Left => state.size.0 as i32 - dx,
                ResizeEdge::Right => state.size.0 as i32 + dx,
            }
            .max(MIN_W);
            let height = (state.size.1 as i32 + (pointer.1 - state.pointer.1)).max(MIN_H) as u32;
            let x = match state.edge {
                ResizeEdge::Left => state.x + state.size.0 as i32 - width,
                ResizeEdge::Right => state.x,
            };
            let target = (x, width as u32, height);
            if target != state.applied {
                let _ = chrome.conn.configure_window(
                    chrome.window,
                    &ConfigureWindowAux::new()
                        .x(x)
                        .width(width as u32)
                        .height(height),
                );
                let _ = chrome.conn.flush();
                state.applied = target;
                if let Ok(mut slot) = RESIZE.lock() {
                    *slot = Some(state);
                }
            }
            if !down {
                crate::window_state::save_window_size((state.applied.1, state.applied.2));
                if let Ok(mut slot) = RESIZE.lock() {
                    *slot = None;
                }
                redock_after_resize(chrome);
            }
        });
    }

    /// Follow the pointer while the left button is held; release ends the drag.
    pub fn pump_move() {
        let mut state = match MOVE.lock() {
            Ok(guard) => match *guard {
                Some(state) => state,
                None => return,
            },
            Err(_) => return,
        };

        with_chrome(|chrome| {
            let Some((pointer, down)) = pointer_state(chrome) else {
                return;
            };
            let target = (
                state.window.0 + (pointer.0 - state.pointer.0),
                state.window.1 + (pointer.1 - state.pointer.1),
            );
            // Re-issuing an identical move makes KWin drift the frame, so only send
            // the position when it actually changed. The final move is applied even
            // on the release frame, so the window lands exactly under the pointer.
            if target != state.applied {
                let _ = chrome.conn.configure_window(
                    chrome.window,
                    &ConfigureWindowAux::new().x(target.0).y(target.1),
                );
                let _ = chrome.conn.flush();
                state.applied = target;
                if let Ok(mut slot) = MOVE.lock() {
                    *slot = Some(state);
                }
            }
            if !down {
                if let Ok(mut slot) = MOVE.lock() {
                    *slot = None;
                }
                settle_dock_after_move(chrome, state.window);
            }
        });
    }

    fn window_rect(conn: &RustConnection, window: Window) -> Option<Rect> {
        let geometry = conn.get_geometry(window).ok()?.reply().ok()?;
        let origin = conn
            .translate_coordinates(window, geometry.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        Some(Rect {
            x: origin.dst_x as i32,
            y: origin.dst_y as i32,
            w: geometry.width as i32,
            h: geometry.height as i32,
        })
    }

    fn property_bytes(conn: &RustConnection, window: Window, property: u32) -> Option<Vec<u8>> {
        let reply = conn
            .get_property(false, window, property, AtomEnum::ANY, 0, 1024)
            .ok()?
            .reply()
            .ok()?;
        Some(reply.value)
    }

    fn is_iconic(conn: &RustConnection, window: Window) -> bool {
        let Some(wm_state) = intern(conn, b"WM_STATE") else {
            return false;
        };
        conn.get_property(false, window, wm_state, AtomEnum::ANY, 0, 2)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| reply.value32().and_then(|mut values| values.next()))
            == Some(ICONIC_STATE)
    }

    fn is_host(conn: &RustConnection, window: Window) -> bool {
        let class = property_bytes(conn, window, AtomEnum::WM_CLASS.into()).unwrap_or_default();
        if !class.split(|&b| b == 0).any(|part| part == HOST_WM_CLASS) {
            return false;
        }
        let net_wm_name = intern(conn, b"_NET_WM_NAME");
        [net_wm_name, Some(AtomEnum::WM_NAME.into())]
            .into_iter()
            .flatten()
            .filter_map(|atom| property_bytes(conn, window, atom))
            .any(|name| name.starts_with(HOST_TITLE_PREFIX))
    }

    /// The host's main window: the largest matching top-level client. Clients sit directly under
    /// the root or one level down inside a window-manager frame.
    fn find_host(chrome: &Chrome) -> Option<Window> {
        let conn = &chrome.conn;
        let frames = conn.query_tree(chrome.root).ok()?.reply().ok()?.children;
        let mut best: Option<(i64, Window)> = None;
        for frame in frames {
            let mut candidates = vec![frame];
            if let Some(tree) = conn.query_tree(frame).ok().and_then(|c| c.reply().ok()) {
                candidates.extend(tree.children);
            }
            for window in candidates {
                if window == chrome.window || !is_host(conn, window) {
                    continue;
                }
                let Some(rect) = window_rect(conn, window) else {
                    continue;
                };
                let area = rect.w as i64 * rect.h as i64;
                if best.is_none_or(|(best_area, _)| area > best_area) {
                    best = Some((area, window));
                }
            }
        }
        best.map(|(_, window)| window)
    }

    /// Point `WM_TRANSIENT_FOR` at the host (or clear it), and keep Always on Top off while linked
    /// so the window rides just above the host instead of floating over every app.
    fn link_to_host(chrome: &Chrome, dock: &mut DockState, host: Option<Window>) {
        if dock.linked_to == host {
            return;
        }
        let transient_for: u32 = AtomEnum::WM_TRANSIENT_FOR.into();
        match host {
            Some(host) => {
                let _ = chrome.conn.change_property32(
                    PropMode::REPLACE,
                    chrome.window,
                    transient_for,
                    AtomEnum::WINDOW,
                    &[host],
                );
            }
            None => {
                let _ = chrome.conn.delete_property(chrome.window, transient_for);
            }
        }
        dock.linked_to = host;
        let pref = ALWAYS_ON_TOP.lock().map(|g| *g).unwrap_or(true);
        send_above(chrome, pref && host.is_none());
        let _ = chrome.conn.flush();
    }

    /// The followed host, looked up again (at most once per interval) if it is unknown or gone.
    fn current_host(chrome: &Chrome, dock: &mut DockState) -> Option<Window> {
        if let Some(host) = dock.host {
            if window_rect(&chrome.conn, host).is_some() {
                return Some(host);
            }
            dock.host = None;
        }
        let due = dock
            .last_search
            .is_none_or(|at| at.elapsed() >= HOST_SEARCH_INTERVAL);
        if due {
            dock.last_search = Some(Instant::now());
            dock.host = find_host(chrome);
        }
        dock.host
    }

    /// While docked, keep the window glued to the host's top strip and in step with its
    /// minimized state. Call every frame; does nothing when undocked or mid-drag.
    pub fn pump_dock() {
        let dragging = MOVE.lock().map(|g| g.is_some()).unwrap_or(true)
            || RESIZE.lock().map(|g| g.is_some()).unwrap_or(true);
        if dragging {
            return;
        }
        let Ok(mut dock) = DOCK.lock() else {
            return;
        };
        ensure_loaded(&mut dock);
        let Some(offsets) = dock.offsets else {
            return;
        };
        with_chrome(|chrome| {
            let Some(host) = current_host(chrome, &mut dock) else {
                link_to_host(chrome, &mut dock, None);
                return;
            };
            let conn = &chrome.conn;
            let ours_iconic = is_iconic(conn, chrome.window);

            // Minimizing and restoring with the host is left to the window manager: as the
            // host's transient, the WM hides and restores us together with it. Doing it
            // ourselves backfires: a self-minimize counts as the user's, so the WM then
            // leaves us down when the host comes back (and it keeps minimized windows
            // mapped, so mapping cannot restore them).
            //
            // We stay linked only while the host is up, or while we are hidden along with it.
            // Showing while the host is minimized (launched then, or shown by the hotkey)
            // means standing alone: linked, activating us would drag the host back up too.
            // The link returns as soon as the host does.
            if is_iconic(conn, host) {
                let since = *dock.host_down_since.get_or_insert_with(Instant::now);
                if !ours_iconic && since.elapsed() >= HOST_DOWN_GRACE {
                    link_to_host(chrome, &mut dock, None);
                }
            } else {
                dock.host_down_since = None;
                link_to_host(chrome, &mut dock, Some(host));
            }
            if ours_iconic {
                return;
            }

            let (Some(host_rect), Some(ours)) =
                (window_rect(conn, host), window_rect(conn, chrome.window))
            else {
                return;
            };
            let target = dock::docked_rect(host_rect, offsets, ours.h, MIN_W);
            // Only reconfigure on a real change: re-sending identical geometry can make
            // some window managers drift the frame.
            if (ours.x, ours.y, ours.w) != (target.x, target.y, target.w) {
                let _ = conn.configure_window(
                    chrome.window,
                    &ConfigureWindowAux::new()
                        .x(target.x)
                        .y(target.y)
                        .width(target.w as u32),
                );
                let _ = conn.flush();
            }
        });
    }

    /// A move just ended: dock if the window was dropped on the host's top strip, else undock.
    ///
    /// `drag_origin` is where the window sat when the drag began: docking from a free position
    /// remembers that spot (not the drop point, which is already in the strip) for unstick.
    fn settle_dock_after_move(chrome: &Chrome, drag_origin: (i32, i32)) {
        let Ok(mut dock) = DOCK.lock() else {
            return;
        };
        let host = find_host(chrome);
        let host_rect = host.and_then(|h| window_rect(&chrome.conn, h));
        let ours = window_rect(&chrome.conn, chrome.window);
        let offsets = match (ours, host_rect) {
            (Some(ours), Some(host_rect)) => dock::dock_on_release(ours, host_rect),
            _ => None,
        };
        if offsets.is_none() && dock.offsets.is_none() {
            return;
        }

        ensure_loaded(&mut dock);
        let was_docked = dock.offsets.is_some();
        set_docked(&mut dock, offsets);
        dock.host = host;
        if let (Some(ours), Some(host_rect), Some(_)) = (ours, host_rect, offsets) {
            if !was_docked {
                dock.free_rect = Some(Rect {
                    x: drag_origin.0,
                    y: drag_origin.1,
                    ..ours
                });
            }
            // Snap flush into the strip at the slim height that fits it.
            let _ = chrome.conn.configure_window(
                chrome.window,
                &ConfigureWindowAux::new()
                    .y(host_rect.y)
                    .height(MIN_H as u32),
            );
            let _ = chrome.conn.flush();
            crate::window_state::save_window_size((ours.w as u32, MIN_H as u32));
        }
        link_to_host(chrome, &mut dock, offsets.and(host));
    }

    /// A resize just ended while docked: keep the new width as the new right-edge gap.
    fn redock_after_resize(chrome: &Chrome) {
        let Ok(mut dock) = DOCK.lock() else {
            return;
        };
        if dock.offsets.is_none() {
            return;
        }
        let Some(host) = dock.host else {
            return;
        };
        if let (Some(ours), Some(host_rect)) = (
            window_rect(&chrome.conn, chrome.window),
            window_rect(&chrome.conn, host),
        ) {
            set_docked(&mut dock, Some(dock::offsets_for(ours, host_rect)));
        }
    }

    fn ensure_loaded(dock: &mut DockState) {
        if dock.loaded {
            return;
        }
        dock.loaded = true;
        if let Some(saved) = dock::load() {
            dock.last_offsets = saved.offsets;
            dock.offsets = saved.docked.then_some(saved.offsets);
        }
    }

    /// Record docked (`Some`) or undocked (`None`) and persist it, keeping the last offsets.
    fn set_docked(dock: &mut DockState, offsets: Option<DockOffsets>) {
        if let Some(offsets) = offsets {
            dock.last_offsets = offsets;
        }
        dock.offsets = offsets;
        dock::save(dock::Saved {
            offsets: dock.last_offsets,
            docked: offsets.is_some(),
        });
    }

    /// Whether the window is docked to the host (for the stick button's look).
    pub fn is_docked() -> bool {
        DOCK.lock().is_ok_and(|dock| dock.offsets.is_some())
    }

    /// The stick button: dock into the host's top strip at the slim height, or pop back out
    /// to where the window was before it docked.
    pub fn toggle_dock() -> DockToggle {
        let Ok(mut dock) = DOCK.lock() else {
            return DockToggle::HostNotFound;
        };
        ensure_loaded(&mut dock);
        with_chrome(|chrome| {
            if dock.offsets.is_some() {
                undock_now(chrome, &mut dock);
                DockToggle::Undocked
            } else {
                dock_now(chrome, &mut dock)
            }
        })
        .unwrap_or(DockToggle::HostNotFound)
    }

    fn configure_rect(chrome: &Chrome, rect: Rect) {
        let _ = chrome.conn.configure_window(
            chrome.window,
            &ConfigureWindowAux::new()
                .x(rect.x)
                .y(rect.y)
                .width(rect.w.max(MIN_W) as u32)
                .height(rect.h.max(MIN_H) as u32),
        );
        let _ = chrome.conn.flush();
        crate::window_state::save_window_size((rect.w.max(MIN_W) as u32, rect.h.max(MIN_H) as u32));
    }

    fn dock_now(chrome: &Chrome, dock: &mut DockState) -> DockToggle {
        let Some(host) = find_host(chrome) else {
            return DockToggle::HostNotFound;
        };
        let (Some(host_rect), Some(ours)) = (
            window_rect(&chrome.conn, host),
            window_rect(&chrome.conn, chrome.window),
        ) else {
            return DockToggle::HostNotFound;
        };
        dock.free_rect = Some(ours);
        configure_rect(
            chrome,
            dock::docked_rect(host_rect, dock.last_offsets, MIN_H, MIN_W),
        );
        let offsets = dock.last_offsets;
        set_docked(dock, Some(offsets));
        dock.host = Some(host);
        dock.host_down_since = None;
        link_to_host(chrome, dock, Some(host));
        DockToggle::Docked
    }

    /// How far below the host's top an unstuck window lands when there is no earlier free
    /// position to return to (docked since launch): clear of the strip, near where it was.
    const UNSTICK_DROP: i32 = 60;

    fn undock_now(chrome: &Chrome, dock: &mut DockState) {
        let ours = window_rect(&chrome.conn, chrome.window);
        let host_top = dock
            .host
            .and_then(|host| window_rect(&chrome.conn, host))
            .map(|host| host.y);
        // Back to the pre-dock spot, unless that is unknown (docked since launch) or would
        // land in the strip again: then drop just below the strip where it is.
        let clear_of_strip = |rect: &Rect| host_top.is_none_or(|top| rect.y >= top + UNSTICK_DROP);
        let target = dock.free_rect.take().filter(clear_of_strip).or_else(|| {
            ours.map(|ours| Rect {
                y: host_top.unwrap_or(ours.y) + UNSTICK_DROP,
                ..ours
            })
        });
        set_docked(dock, None);
        link_to_host(chrome, dock, None);
        if let Some(target) = target {
            configure_rect(chrome, target);
        }
    }
}
