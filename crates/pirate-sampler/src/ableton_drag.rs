//! Wine drag bridge for Ableton Live (standalone, X11 only).
//!
//! Ableton's Wine runtime only implements the XDND target role, so dragging a clip out of Ableton
//! never sends X11 drag events to Pirate Sampler. A small helper DLL injected into Ableton (see
//! `tools/ableton-drag/`) watches Wine's OLE drag tracker, reads the dragged `CF_HDROP` paths and
//! sends them to this process over a loopback UDP packet. This module listens for that packet,
//! watches the pointer until the left button is released, and queues the files through the same
//! `nih_plug::editor::push_dropped_files` path as a native XDND drop.
//!
//! Only active when the helper DLL is injected; native drops (Bitwig, file managers) continue to
//! use the in-process XDND target in baseview.

use std::net::{SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt as _, KeyButMask, Window};
use x11rb::rust_connection::RustConnection;

/// Must match `PS_ABLETON_DRAG_PORT` in `tools/ableton-drag/ps_ableton_drag.c`.
const PORT: u16 = 47823;
const START_PREFIX: &[u8] = b"PSABLETON_START\n";
const END_PACKET: &[u8] = b"PSABLETON_END\n";
/// Reply to the helper DLL so it can post Escape to Wine's drag tracker and end its drag loop.
const RELEASE_PACKET: &[u8] = b"PSABLETON_RELEASE\n";
/// How long Wine's drag end must be followed by the button release before it counts as a cancel
/// (pressing Escape ends the OLE drag while the mouse button is still held).
const END_GRACE: Duration = Duration::from_millis(150);
/// Delay before telling the helper to end Wine's drag loop after a release outside our window, so
/// drags that stay inside Ableton can finish through Wine's own OLE drop path first.
const OUTSIDE_RELEASE_DELAY: Duration = Duration::from_millis(100);

static WINDOW: AtomicU32 = AtomicU32::new(0);
static STARTED: AtomicBool = AtomicBool::new(false);

/// Remember the standalone's outer X11 window id. Called from the editor loop once chrome attaches.
pub fn set_window(window: u32) {
    WINDOW.store(window, Ordering::Relaxed);
}

/// Start the loopback listener once. Safe to call repeatedly.
pub fn start() {
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("ableton-drag-bridge".to_string())
        .spawn(|| {
            if let Err(error) = run() {
                debug(&format!("listener stopped: {error}"));
            }
        });
    if let Err(error) = spawned {
        STARTED.store(false, Ordering::Release);
        debug(&format!("cannot spawn listener: {error}"));
    }
}

fn debug(message: &str) {
    if std::env::var_os("PIRATE_SAMPLER_XDND_DEBUG").is_some() {
        eprintln!("[ableton-drag] {message}");
    }
}

struct DragState {
    paths: Vec<PathBuf>,
    end_seen_at: Option<Instant>,
    reply: Option<SocketAddr>,
}

fn run() -> Result<(), String> {
    let sock = UdpSocket::bind(("127.0.0.1", PORT))
        .map_err(|error| format!("bind 127.0.0.1:{PORT}: {error}"))?;
    sock.set_nonblocking(true)
        .map_err(|error| format!("nonblocking socket: {error}"))?;

    let (conn, screen_num) = x11rb::connect(None).map_err(|error| format!("X11: {error}"))?;
    let root = conn.setup().roots[screen_num].root;

    let mut buf = [0u8; 16 * 1024];
    let mut active: Option<DragState> = None;
    let mut pending_release: Option<(Instant, SocketAddr)> = None;

    loop {
        loop {
            match sock.recv_from(&mut buf) {
                Ok((len, from)) => {
                    let packet = &buf[..len];
                    if let Some(rest) = packet.strip_prefix(START_PREFIX) {
                        let paths = parse_paths(rest);
                        if !paths.is_empty() {
                            debug(&format!("drag start: {} file(s)", paths.len()));
                            active = Some(DragState {
                                paths,
                                end_seen_at: None,
                                reply: Some(from),
                            });
                            pending_release = None;
                        }
                    } else if packet == END_PACKET {
                        if let Some(drag) = active.as_mut() {
                            drag.end_seen_at.get_or_insert_with(Instant::now);
                        }
                        pending_release = None;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }

        if let Some(drag) = active.as_mut() {
            let window = WINDOW.load(Ordering::Relaxed);
            let pointer = (window != 0)
                .then(|| pointer_state(&conn, root, window))
                .flatten();

            match pointer {
                Some((inside, button_down)) => {
                    if button_down {
                        if let Some(since) = drag.end_seen_at {
                            if since.elapsed() >= END_GRACE {
                                debug("drag cancelled");
                                nih_plug::editor::set_drag_hover(false);
                                active = None;
                            } else {
                                nih_plug::editor::set_drag_hover(inside);
                            }
                        } else {
                            nih_plug::editor::set_drag_hover(inside);
                        }
                    } else {
                        nih_plug::editor::set_drag_hover(false);
                        let drag = active.take().expect("active drag");
                        if inside {
                            if let Some(addr) = drag.reply {
                                let _ = sock.send_to(RELEASE_PACKET, addr);
                            }
                            debug(&format!("drop: {} file(s)", drag.paths.len()));
                            nih_plug::editor::push_dropped_files(drag.paths);
                        } else {
                            if let Some(addr) = drag.reply {
                                pending_release =
                                    Some((Instant::now() + OUTSIDE_RELEASE_DELAY, addr));
                            }
                            debug("released outside window");
                        }
                    }
                }
                None => {
                    // No pointer state this tick (window unmapped or X error); try again.
                }
            }
        }

        if let Some((deadline, addr)) = pending_release {
            if Instant::now() >= deadline {
                pending_release = None;
                debug("drag loop still open after release");
                let _ = sock.send_to(RELEASE_PACKET, addr);
            }
        }

        if active.is_some() {
            std::thread::sleep(Duration::from_millis(4));
        } else {
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

fn parse_paths(data: &[u8]) -> Vec<PathBuf> {
    data.split(|byte| *byte == b'\n')
        .filter_map(|line| {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.is_empty() {
                None
            } else {
                Some(PathBuf::from(String::from_utf8_lossy(line).into_owned()))
            }
        })
        .collect()
}

/// Pointer position over our window plus whether the left button is held. `None` when the X
/// server cannot answer right now, so a transient error never fakes a release.
fn pointer_state(conn: &RustConnection, root: Window, window: Window) -> Option<(bool, bool)> {
    let pointer = conn.query_pointer(root).ok()?.reply().ok()?;
    let x = pointer.root_x as i32;
    let y = pointer.root_y as i32;
    let button_down = pointer.mask.contains(KeyButMask::BUTTON1);

    let geometry = conn.get_geometry(window).ok()?.reply().ok()?;
    let origin = conn
        .translate_coordinates(window, root, 0, 0)
        .ok()?
        .reply()
        .ok()?;
    let left = origin.dst_x as i32;
    let top = origin.dst_y as i32;
    let right = left + geometry.width as i32;
    let bottom = top + geometry.height as i32;
    let inside = x >= left && x < right && y >= top && y < bottom;

    Some((inside, button_down))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unix_paths_one_per_line() {
        let paths = parse_paths(b"/home/u/a b.wav\n/tmp/c.wav\r\n\n");
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/home/u/a b.wav"),
                PathBuf::from("/tmp/c.wav")
            ]
        );
        assert!(parse_paths(b"\n").is_empty());
    }
}
