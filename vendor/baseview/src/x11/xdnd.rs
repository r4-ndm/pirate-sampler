//! X11 XDND (Drag and Drop Protocol v5) target role.
//!
//! The top-level baseview window advertises `XdndAware` (set in `window.rs`). This module
//! answers the drag source's ClientMessages (`XdndEnter`, `XdndPosition`, `XdndLeave`,
//! `XdndDrop`), requests the dropped files through `XdndSelection`, and turns them into the
//! same drag events the Windows backend emits (`MouseEvent::DragEntered`, `DragMoved`,
//! `DragLeft`, `DragDropped` with `DropData::Files`).

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::OnceLock;

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, SelectionNotifyEvent, Window,
};
use x11rb::xcb_ffi::XCBConnection;

use crate::{PhyPoint, Point, WindowInfo};

/// Highest XDND version this target speaks (advertised in `XdndAware`).
pub(super) const XDND_VERSION: u32 = 5;

/// Print drag-and-drop diagnostics to stderr when `PIRATE_SAMPLER_XDND_DEBUG` is set.
fn debug_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("PIRATE_SAMPLER_XDND_DEBUG").is_some())
}

macro_rules! xdnd_debug {
    ($($arg:tt)*) => {
        if debug_enabled() {
            eprintln!("[xdnd] {}", format_args!($($arg)*));
        }
    };
}

fn atom_name(conn: &XCBConnection, atom: Atom) -> String {
    conn.get_atom_name(atom)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map(|reply| String::from_utf8_lossy(&reply.name).into_owned())
        .unwrap_or_else(|| format!("atom#{atom}"))
}

#[derive(Clone, Copy)]
struct Atoms {
    xdnd_selection: Atom,
    xdnd_type_list: Atom,
    enter: Atom,
    position: Atom,
    status: Atom,
    leave: Atom,
    drop: Atom,
    finished: Atom,
    action_copy: Atom,
    uri_list: Atom,
    text_plain: Atom,
    drop_property: Atom,
}

impl Atoms {
    fn intern_all(conn: &XCBConnection) -> Option<Self> {
        let intern = |name: &[u8]| -> Option<Atom> {
            conn.intern_atom(false, name)
                .ok()?
                .reply()
                .ok()
                .map(|reply| reply.atom)
        };
        Some(Self {
            xdnd_selection: intern(b"XdndSelection")?,
            xdnd_type_list: intern(b"XdndTypeList")?,
            enter: intern(b"XdndEnter")?,
            position: intern(b"XdndPosition")?,
            status: intern(b"XdndStatus")?,
            leave: intern(b"XdndLeave")?,
            drop: intern(b"XdndDrop")?,
            finished: intern(b"XdndFinished")?,
            action_copy: intern(b"XdndActionCopy")?,
            uri_list: intern(b"text/uri-list")?,
            text_plain: intern(b"text/plain")?,
            drop_property: intern(b"BASEVIEW_XDND_DATA")?,
        })
    }
}

/// A drag event to hand to the window handler as a [`crate::MouseEvent`].
pub(super) enum XdndEvent {
    DragEntered(Point),
    DragMoved(Point),
    DragLeft,
    DragDropped(Point, Vec<PathBuf>),
}

/// XDND target state for one top-level window.
pub(super) struct XdndTarget {
    atoms: Option<Atoms>,
    source: Option<Window>,
    accepted: bool,
    request_type: Atom,
    hovering: bool,
    last_pos: Point,
    awaiting_drop: Option<Window>,
}

impl XdndTarget {
    pub(super) fn new(conn: &XCBConnection) -> Self {
        Self {
            atoms: Atoms::intern_all(conn),
            source: None,
            accepted: false,
            request_type: 0,
            hovering: false,
            last_pos: Point::new(0.0, 0.0),
            awaiting_drop: None,
        }
    }

    pub(super) fn handle_client_message(
        &mut self,
        conn: &XCBConnection,
        root: Window,
        window: Window,
        msg: &ClientMessageEvent,
        window_info: &WindowInfo,
    ) -> Vec<XdndEvent> {
        let Some(atoms) = self.atoms else {
            return Vec::new();
        };
        let data = msg.data.as_data32();
        if msg.type_ == atoms.enter {
            self.handle_enter(conn, &atoms, data)
        } else if msg.type_ == atoms.position {
            self.handle_position(conn, root, window, &atoms, data, window_info)
        } else if msg.type_ == atoms.leave {
            self.handle_leave(data)
        } else if msg.type_ == atoms.drop {
            self.handle_drop(conn, window, &atoms, data)
        } else {
            xdnd_debug!("unhandled client message {}", atom_name(conn, msg.type_));
            Vec::new()
        }
    }

    fn handle_enter(
        &mut self,
        conn: &XCBConnection,
        atoms: &Atoms,
        data: [u32; 5],
    ) -> Vec<XdndEvent> {
        let source = data[0];
        let version = (data[1] >> 24) & 0xFF;
        if version > XDND_VERSION {
            return Vec::new();
        }

        let mut offered: Vec<Atom> = Vec::new();
        if data[1] & 1 != 0 {
            // More than three types: the full list lives in the source's XdndTypeList property.
            if let Ok(cookie) =
                conn.get_property(false, source, atoms.xdnd_type_list, AtomEnum::ATOM, 0, 1024)
            {
                if let Ok(reply) = cookie.reply() {
                    if let Some(values) = reply.value32() {
                        offered.extend(values);
                    }
                }
            }
        } else {
            offered.extend(data[2..5].iter().copied().filter(|&atom| atom != 0));
        }

        let request_type = if offered.contains(&atoms.uri_list) {
            atoms.uri_list
        } else if offered.contains(&atoms.text_plain) {
            atoms.text_plain
        } else {
            0
        };
        if debug_enabled() {
            let names: Vec<String> = offered.iter().map(|&atom| atom_name(conn, atom)).collect();
            xdnd_debug!(
                "enter source=0x{source:x} version={version} types={names:?} -> {}",
                if request_type != 0 {
                    atom_name(conn, request_type)
                } else {
                    "rejected".to_string()
                }
            );
        }

        let was_hovering = self.hovering;
        self.source = Some(source);
        self.accepted = request_type != 0;
        self.request_type = request_type;
        self.hovering = false;
        self.awaiting_drop = None;
        if was_hovering {
            vec![XdndEvent::DragLeft]
        } else {
            Vec::new()
        }
    }

    fn handle_position(
        &mut self,
        conn: &XCBConnection,
        root: Window,
        window: Window,
        atoms: &Atoms,
        data: [u32; 5],
        window_info: &WindowInfo,
    ) -> Vec<XdndEvent> {
        let source = data[0];
        if self.source != Some(source) {
            return Vec::new();
        }

        let packed = data[2];
        let root_x = i32::from((packed >> 16) as u16 as i16);
        let root_y = i32::from((packed & 0xFFFF) as u16 as i16);
        let local = conn
            .translate_coordinates(root, window, root_x as i16, root_y as i16)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map(|reply| (i32::from(reply.dst_x), i32::from(reply.dst_y)))
            .unwrap_or((root_x, root_y));
        let position = PhyPoint::new(local.0, local.1).to_logical(window_info);
        self.last_pos = position;

        send_status(conn, atoms, window, source, self.accepted);
        if !self.accepted {
            return Vec::new();
        }
        if self.hovering {
            vec![XdndEvent::DragMoved(position)]
        } else {
            self.hovering = true;
            vec![XdndEvent::DragEntered(position)]
        }
    }

    fn handle_leave(&mut self, data: [u32; 5]) -> Vec<XdndEvent> {
        let source = data[0];
        if self.source != Some(source) {
            return Vec::new();
        }
        xdnd_debug!("leave source=0x{source:x}");
        let was_hovering = self.hovering;
        self.reset();
        if was_hovering {
            vec![XdndEvent::DragLeft]
        } else {
            Vec::new()
        }
    }

    fn handle_drop(
        &mut self,
        conn: &XCBConnection,
        window: Window,
        atoms: &Atoms,
        data: [u32; 5],
    ) -> Vec<XdndEvent> {
        let source = data[0];
        if self.source != Some(source) {
            return Vec::new();
        }
        let was_hovering = self.hovering;
        self.hovering = false;
        xdnd_debug!(
            "drop source=0x{source:x} accepted={} request_type={} time={}",
            self.accepted,
            atom_name(conn, self.request_type),
            data[2]
        );
        if self.accepted && self.request_type != 0 {
            self.awaiting_drop = Some(source);
            let time = data[2];
            let _ = conn.convert_selection(
                window,
                atoms.xdnd_selection,
                self.request_type,
                atoms.drop_property,
                time,
            );
            let _ = conn.flush();
            Vec::new()
        } else {
            send_finished(conn, atoms, window, source, false);
            self.reset();
            if was_hovering {
                vec![XdndEvent::DragLeft]
            } else {
                Vec::new()
            }
        }
    }

    pub(super) fn handle_selection_notify(
        &mut self,
        conn: &XCBConnection,
        window: Window,
        event: &SelectionNotifyEvent,
    ) -> Option<XdndEvent> {
        let atoms = self.atoms?;
        if event.selection != atoms.xdnd_selection || event.requestor != window {
            return None;
        }
        let source = self.awaiting_drop.take()?;
        let paths = if event.property != x11rb::NONE {
            conn.get_property(true, window, event.property, AtomEnum::ANY, 0, 16_384)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .map(|reply| {
                    let paths = parse_uri_list(&reply.value);
                    xdnd_debug!(
                        "selection property={} type={} len={} preview={:?} -> {:?}",
                        atom_name(conn, event.property),
                        atom_name(conn, reply.type_),
                        reply.value.len(),
                        String::from_utf8_lossy(&reply.value[..reply.value.len().min(200)]),
                        paths
                    );
                    paths
                })
                .unwrap_or_default()
        } else {
            xdnd_debug!(
                "selection notify with no property (target {})",
                atom_name(conn, event.target)
            );
            Vec::new()
        };
        let accepted = !paths.is_empty();
        send_finished(conn, &atoms, window, source, accepted);
        let position = self.last_pos;
        self.reset();
        if accepted {
            Some(XdndEvent::DragDropped(position, paths))
        } else {
            // Clear any hover highlight when the selection yielded no files.
            Some(XdndEvent::DragLeft)
        }
    }

    fn reset(&mut self) {
        self.source = None;
        self.accepted = false;
        self.request_type = 0;
        self.hovering = false;
        self.awaiting_drop = None;
    }
}

fn send_status(
    conn: &XCBConnection,
    atoms: &Atoms,
    target_window: Window,
    source: Window,
    accepted: bool,
) {
    let flags = u32::from(accepted);
    let action = if accepted { atoms.action_copy } else { 0 };
    // An empty rectangle means "send another XdndPosition when the mouse moves"; the sampler
    // does not need a finer-grained hover region.
    let event = ClientMessageEvent::new(
        32,
        source,
        atoms.status,
        [target_window, flags, 0, 0, action],
    );
    let _ = conn.send_event(false, source, EventMask::NO_EVENT, event);
    let _ = conn.flush();
}

fn send_finished(
    conn: &XCBConnection,
    atoms: &Atoms,
    target_window: Window,
    source: Window,
    accepted: bool,
) {
    let flags = u32::from(accepted);
    let action = if accepted { atoms.action_copy } else { 0 };
    let event = ClientMessageEvent::new(
        32,
        source,
        atoms.finished,
        [target_window, flags, action, 0, 0],
    );
    let _ = conn.send_event(false, source, EventMask::NO_EVENT, event);
    let _ = conn.flush();
}

/// Parse a `text/uri-list` (or newline-separated plain path) payload into filesystem paths.
fn parse_uri_list(bytes: &[u8]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for raw_line in bytes.split(|&byte| byte == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        let line = trim_ascii_whitespace(line);
        if line.is_empty() || line[0] == b'#' {
            continue;
        }
        if let Some(rest) = line.strip_prefix(b"file:") {
            // Accept `file:/path` (Bitwig), `file:///path` and `file://localhost/path`.
            // `file://host/path` with a remote host is rejected.
            let path = if let Some(authority_and_path) = rest.strip_prefix(b"//") {
                let Some(slash) = authority_and_path.iter().position(|&byte| byte == b'/') else {
                    continue;
                };
                let host = &authority_and_path[..slash];
                if !host.is_empty() && host != b"localhost" {
                    continue;
                }
                &authority_and_path[slash..]
            } else if rest.first() == Some(&b'/') {
                rest
            } else {
                continue;
            };
            let decoded = percent_decode(path);
            if !decoded.is_empty() {
                paths.push(PathBuf::from(OsString::from_vec(decoded)));
            }
        } else if line[0] == b'/' {
            paths.push(PathBuf::from(OsString::from_vec(line.to_vec())));
        }
    }
    paths
}

fn trim_ascii_whitespace(mut bytes: &[u8]) -> &[u8] {
    while let Some((first, rest)) = bytes.split_first() {
        if first.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    while let Some((last, rest)) = bytes.split_last() {
        if last.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

fn percent_decode(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input[i] == b'%' && i + 2 < input.len() {
            if let (Some(high), Some(low)) = (hex_value(input[i + 1]), hex_value(input[i + 2])) {
                out.push((high << 4) | low);
                i += 3;
                continue;
            }
        }
        out.push(input[i]);
        i += 1;
    }
    out
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_uri_list_with_percent_escapes_and_comments() {
        let list = b"# comment\r\nfile:///home/me/My%20Clip.wav\r\nfile://localhost/tmp/b.wav\n\n";
        assert_eq!(
            parse_uri_list(list),
            vec![
                PathBuf::from("/home/me/My Clip.wav"),
                PathBuf::from("/tmp/b.wav"),
            ]
        );
    }

    #[test]
    fn accepts_plain_paths_and_skips_remote_hosts() {
        let list = b"/tmp/plain.wav\nfile://otherhost/tmp/remote.wav\n";
        assert_eq!(parse_uri_list(list), vec![PathBuf::from("/tmp/plain.wav")]);
        assert!(parse_uri_list(b"file://remote/tmp/a.wav\r\n").is_empty());
    }

    #[test]
    fn accepts_single_slash_file_uri() {
        // Bitwig sends `file:/path` with a single slash in text/uri-list.
        let list = b"file:/home/me/clip_1.00s_123.wav\r\n";
        assert_eq!(
            parse_uri_list(list),
            vec![PathBuf::from("/home/me/clip_1.00s_123.wav")]
        );
        assert_eq!(
            parse_uri_list(b"file:/tmp/My%20Clip.wav"),
            vec![PathBuf::from("/tmp/My Clip.wav")]
        );
    }
}
