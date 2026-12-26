//! Selection resolution, WAV clip rendering, clipboard copy, save dialog export,
//! and native X11 drag-out orchestration.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{SystemTime, UNIX_EPOCH};

use nih_plug_egui::egui;
use pirate_sampler_dsp::{
    copy_selection, decode_clip_file, trim_silence, write_interleaved_wav, BufferDuration,
    DecodedClip, RingBuffer, Selection,
};

use crate::editor::EditorState;
use crate::xdnd;

/// Resolves normalized `(0.0..1.0)` selection bounds from `EditorState` into sample frame indices
/// and the current sample rate.
pub fn resolve_selection(ed: &EditorState) -> Result<(Selection, f32), String> {
    let Some((a, b)) = ed.selection else {
        return Err("No selection active.".to_string());
    };
    let start_n = a.min(b);
    let end_n = a.max(b);
    if (end_n - start_n) < 0.000_1 {
        return Err("Selection too small.".to_string());
    }

    let ring = ed.ring.lock();
    if ring.filled_frames() == 0 {
        return Err("Buffer is empty.".to_string());
    }
    let sel = ring
        .selection_at(start_n, end_n)
        .ok_or_else(|| "Selection holds no recorded audio.".to_string())?;
    let sr = ring.sample_rate();
    Ok((sel, sr))
}

/// Returns the user's clip cache directory (`~/.cache/pirate-sampler/clips`), creating it if needed.
pub fn get_clips_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    let clips = base.join("pirate-sampler").join("clips");
    let _ = std::fs::create_dir_all(&clips);
    clips
}

/// Opens the clips cache directory in the system file manager.
pub fn open_clips_folder() -> String {
    let dir = get_clips_dir();
    let _ = Command::new("xdg-open").arg(&dir).spawn();
    format!("Opened {}", dir.display())
}

/// Renders the current selection to a timestamped WAV file in the clips cache directory
/// and updates `latest.wav`. Leading and trailing silence is trimmed so drag-out and clipboard
/// copies start and end on the audio. Returns `(filename, full_path)`.
fn render_selection_to_cache(
    ring: &parking_lot::Mutex<RingBuffer>,
    sel: Selection,
    sr: f32,
) -> Result<(String, PathBuf), String> {
    let dir = get_clips_dir();
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    // Copy under the lock, write after releasing it: disk I/O must never stall the audio thread.
    let samples =
        copy_selection(&ring.lock(), sel).map_err(|e| format!("Failed to render clip: {e}"))?;
    let samples = trim_silence(&samples);
    let filename = format!(
        "clip_{:.2}s_{}.wav",
        (samples.len() / 2) as f32 / sr,
        timestamp
    );
    let file_path = dir.join(&filename);
    write_interleaved_wav(samples, sr, &file_path)
        .map_err(|e| format!("Failed to render clip: {e}"))?;

    let latest_path = dir.join("latest.wav");
    let _ = std::fs::copy(&file_path, &latest_path);

    Ok((filename, file_path))
}

/// A dropped audio file being decoded on a background thread.
pub struct PendingClipLoad {
    rx: Receiver<Result<(String, DecodedClip), String>>,
}

/// Result of polling a dropped clip load.
pub enum DropLoadOutcome {
    /// The clip is now in the ring; the message carries the status line.
    Loaded(String),
    /// The clip could not be loaded; the message carries the status line.
    Failed(String),
}

/// Starts decoding a file dropped onto the window. Returns the status line to show while the
/// background decode runs.
pub fn start_dropped_load(ed: &mut EditorState, paths: Vec<PathBuf>) -> String {
    let Some(path) = paths.into_iter().next() else {
        return "No file dropped.".to_string();
    };
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let target_rate = ed.ring.lock().sample_rate();
    let (tx, rx) = mpsc::channel();
    let thread_name = name.clone();
    std::thread::spawn(move || {
        let result = decode_clip_file(&path, target_rate)
            .map(|clip| (thread_name.clone(), clip))
            .map_err(|error| format!("Cannot load {thread_name}: {error}"));
        let _ = tx.send(result);
    });
    ed.pending_clip_load = Some(PendingClipLoad { rx });
    format!("Loading {name}...")
}

/// Checks whether a dropped clip has finished decoding and, if so, swaps it into the ring
/// buffer and selects it.
pub fn poll_dropped_load(ed: &mut EditorState) -> Option<DropLoadOutcome> {
    let result = {
        let pending = ed.pending_clip_load.as_ref()?;
        match pending.rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("Clip decode failed.".to_string()),
        }
    };
    ed.pending_clip_load = None;
    match result {
        Ok((name, clip)) => Some(DropLoadOutcome::Loaded(load_clip_into_ring(
            ed, &name, clip,
        ))),
        Err(error) => Some(DropLoadOutcome::Failed(error)),
    }
}

/// Replace the ring contents with `clip`, off the audio thread's lock, and select the whole load.
fn load_clip_into_ring(ed: &mut EditorState, name: &str, clip: DecodedClip) -> String {
    let (sample_rate, duration_secs) = {
        let ring = ed.ring.lock();
        let rate = ring.sample_rate();
        (rate, ring.capacity_frames() as f32 / rate)
    };
    let clip_frames = clip.frames();

    // Build the new ring without the lock, then swap it in: the audio thread never waits for the
    // clip copy.
    let mut fresh = RingBuffer::with_max_duration(sample_rate, BufferDuration::new(duration_secs));
    fresh.clear();
    fresh.set_paused(false);
    fresh.write_interleaved(&clip.samples);
    let loaded_frames = fresh.filled_frames();
    let capacity = fresh.capacity_frames();
    fresh.set_paused(true);
    let old = {
        let mut ring = ed.ring.lock();
        std::mem::replace(&mut *ring, fresh)
    };
    drop(old);

    ed.selection = (loaded_frames > 0 && capacity > 0).then(|| {
        let start = (1.0 - loaded_frames as f32 / capacity as f32).clamp(0.0, 1.0);
        (start, 1.0)
    });
    ed.drag_anchor = None;
    ed.selection_body_press = false;
    ed.edge_drag = false;
    ed.loop_slide = None;
    ed.sec_press = None;
    ed.is_panning = false;
    ed.pan_start_pos = None;
    ed.freeze_view = false;
    ed.frozen_peaks = None;
    ed.view_range = (0.0, 1.0);

    let loaded_secs = loaded_frames as f32 / sample_rate;
    if clip_frames > capacity {
        format!("Loaded {name} (last {loaded_secs:.1}s of clip)")
    } else {
        format!("Loaded {name} ({loaded_secs:.1}s)")
    }
}

/// Renders the current selection to a WAV file and immediately starts a grab-less X11 XDND
/// drag session attached to the user's held mouse cursor.
pub fn drag_out_selection(ed: &EditorState) -> String {
    let (sel, sr) = match resolve_selection(ed) {
        Ok(s) => s,
        Err(e) => return e,
    };

    let (filename, file_path) = match render_selection_to_cache(&ed.ring, sel, sr) {
        Ok(res) => res,
        Err(e) => return e,
    };

    xdnd::start_file_drag(file_path);
    format!("Drag {}", filename)
}

/// Renders the current selection to the clips directory and copies its `file://` URI
/// to the system clipboard (X11, Wayland, and egui).
pub fn copy_selection_to_clipboard(ed: &EditorState, ctx: &egui::Context) -> String {
    let (sel, sr) = match resolve_selection(ed) {
        Ok(s) => s,
        Err(e) => return e,
    };

    let (filename, file_path) = match render_selection_to_cache(&ed.ring, sel, sr) {
        Ok(res) => res,
        Err(e) => return e,
    };

    let canonical = file_path.canonicalize().unwrap_or(file_path);
    let uri = format!("file://{}\r\n", canonical.display());
    let path_str = canonical.display().to_string();

    ctx.copy_text(uri.clone());

    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        let _ = Command::new("wl-copy")
            .args(["-t", "text/uri-list", &uri])
            .spawn();
    }

    if std::env::var_os("DISPLAY").is_some() {
        for args in [
            &["-selection", "clipboard", "-t", "text/uri-list"][..],
            &["-selection", "clipboard"][..],
        ] {
            let payload = if args.contains(&"text/uri-list") {
                uri.as_bytes()
            } else {
                path_str.as_bytes()
            };
            if let Ok(mut child) = Command::new("xclip")
                .args(args)
                .stdin(Stdio::piped())
                .spawn()
            {
                if let Some(mut stdin) = child.stdin.take() {
                    use std::io::Write;
                    let _ = stdin.write_all(payload);
                }
            }
        }
    }

    format!("Copied {}", filename)
}

/// Opens a native save-file dialog (`rfd`) to export the selected audio region to a user-chosen path.
pub fn export_selection(ed: &EditorState) -> String {
    let (sel, sr) = match resolve_selection(ed) {
        Ok(s) => s,
        Err(e) => return e,
    };

    let default_name = format!("pirate-sampler-{:.0}s.wav", sel.len() as f32 / sr);

    let path = rfd::FileDialog::new()
        .set_title("Export selection")
        .set_file_name(&default_name)
        .add_filter("WAV", &["wav"])
        .save_file();

    let Some(path) = path else {
        return "Export cancelled.".to_string();
    };

    // Copy under the lock, write after releasing it: disk I/O must never stall the audio thread.
    let samples = match copy_selection(&ed.ring.lock(), sel) {
        Ok(samples) => samples,
        Err(e) => return format!("Export failed: {e}"),
    };
    match write_interleaved_wav(&samples, sr, &path) {
        Ok(()) => format!("Wrote {}", path.display()),
        Err(e) => format!("Export failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hound::{SampleFormat, WavSpec, WavWriter};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn write_clip(path: &std::path::Path, frames: usize) {
        let spec = WavSpec {
            channels: 2,
            sample_rate: 100,
            bits_per_sample: 32,
            sample_format: SampleFormat::Float,
        };
        let mut writer = WavWriter::create(path, spec).unwrap();
        for i in 0..frames {
            writer
                .write_sample(if i % 2 == 0 { 0.25 } else { -0.25 })
                .unwrap();
            writer
                .write_sample(if i % 2 == 0 { -0.25 } else { 0.25 })
                .unwrap();
        }
        writer.finalize().unwrap();
    }

    #[test]
    fn dropped_wav_replaces_the_buffer_and_selects_the_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bridge clip.wav");
        write_clip(&path, 100);

        let ring = Arc::new(parking_lot::Mutex::new(RingBuffer::with_max_duration(
            100.0,
            BufferDuration::new(30.0),
        )));
        {
            let mut guard = ring.lock();
            for _ in 0..5 {
                guard.write_frame(0.9, -0.9);
            }
        }
        let mut ed = EditorState::new(Arc::clone(&ring));
        let status = start_dropped_load(&mut ed, vec![path]);
        assert_eq!(status, "Loading bridge clip.wav...");

        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            match poll_dropped_load(&mut ed) {
                Some(DropLoadOutcome::Loaded(status)) => break status,
                Some(DropLoadOutcome::Failed(error)) => panic!("drop load failed: {error}"),
                None => {}
            }
            assert!(Instant::now() < deadline, "clip decode did not finish");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(status, "Loaded bridge clip.wav (1.0s)");

        let ring = ring.lock();
        assert_eq!(ring.filled_frames(), 100, "old capture is replaced");
        assert_eq!(ring.capacity_frames(), 3000);
        assert!(ring.is_paused());
        assert_eq!(ring.read_logical(0), Some((0.25, -0.25)));
        assert_eq!(ring.read_logical(100), None);
        let (start, end) = ed.selection.expect("the loaded clip is selected");
        assert!((start - (1.0 - 100.0 / 3000.0)).abs() < 1e-6);
        assert_eq!(end, 1.0);
        assert_eq!(ed.view_range, (0.0, 1.0));
    }
}
