//! Side-panel controls, layout constants, top-level `egui` frame orchestration,
//! and keyboard shortcuts.

use std::sync::Arc;

use nih_plug::prelude::*;
use nih_plug_egui::{
    create_egui_editor,
    egui::{self, Color32},
    EguiState,
};
use parking_lot::Mutex;
use pirate_sampler_dsp::{BufferDuration, RingBuffer};

use crate::clips::{copy_selection_to_clipboard, export_selection, open_clips_folder};
use crate::params::{PirateSamplerParams, PLAYBACK_GAIN_MAX_DB, PLAYBACK_GAIN_MIN_DB};
use crate::routing::{switch_input_source, AudioInputSource};
use crate::theme;
use crate::waveform::draw_waveform_card;

// Window and layout geometry constants (840 x 400 compact side-panel layout)
pub const WINDOW_W: f32 = crate::window_state::DEFAULT_WINDOW_SIZE.0 as f32;
pub const WINDOW_H: f32 = crate::window_state::DEFAULT_WINDOW_SIZE.1 as f32;
// Includes room for the stick button beside the logo on the single-row (docked) layout.
pub const SIDE_W: f32 = 192.0;
/// Width of the grab strip on the left edge (the resize handle).
pub const GRIP_STRIP_W: f32 = 14.0;
/// Width of the grab strip on the right edge (matches the left one).
pub const GRIP_STRIP_RIGHT_W: f32 = GRIP_STRIP_W;
/// The stick/unstick (dock to Bitwig) button, drawn just left of the logo.
const DOCK_BTN: f32 = 14.0;
const DOCK_BTN_GAP: f32 = 4.0;
pub const MIN_WAVEFORM_W: f32 = 320.0;
pub const LEFT_MARGIN: i8 = 12;
pub const RIGHT_GAP: i8 = 8;
pub const TOP_MARGIN: i8 = 10;
pub const BOTTOM_MARGIN: i8 = 10;
pub const HORIZONTAL_MARGINS: f32 = (LEFT_MARGIN as f32) + (RIGHT_GAP as f32);
pub const VERTICAL_MARGINS: f32 = (TOP_MARGIN as f32) + (BOTTOM_MARGIN as f32);
pub const WAVEFORM_H: f32 = WINDOW_H - VERTICAL_MARGINS;

/// Playback-gain knob diameter (including its tick ring), shared by both side-panel layouts.
/// Sized so the silver cap fits the 24 px control row of the docked single-row layout.
// GAIN_KNOB_INSET and BUFFER_GAIN_RESERVE below are sized to this; change them together.
const GAIN_KNOB_SIZE: f32 = 36.0;
const GAIN_KNOB_RADIUS: f32 = GAIN_KNOB_SIZE * 0.5;
/// Right-edge inset used by the buffer row's gain knob.
const GAIN_KNOB_INSET: f32 = 21.0;
/// Width reserved on the buffer row for the gain knob beside the slider.
const BUFFER_GAIN_RESERVE: f32 = 60.0;
/// Audio recorded while a scrub bake runs is parked in a ring this long.
const SCRUB_PARKING_SECONDS: f32 = 2.0;

// Side-panel block heights for deterministic overflow calculation
const H_BRAND: f32 = 24.0;
const H_SOURCE_TOGGLE: f32 = 54.0; // 24 + 6 + 24
const H_BUFFER: f32 = 62.0; // label + slider row, with room for the gain knob
const H_TRANSPORT: f32 = 108.0; // 4 * 24 + 3 * 4
const H_MORE_BTN: f32 = 24.0;
const H_EXPORT: f32 = 28.0;
const H_METER: f32 = 24.0; // 14 label + 2 gap + 8 bar
const H_STATUS_LINE: f32 = 14.0;
const SECTION_GAP: f32 = 6.0;

pub const FULL_STACK_NEEDED_H: f32 = H_BRAND
    + H_SOURCE_TOGGLE
    + H_BUFFER
    + H_TRANSPORT
    + H_EXPORT
    + H_METER
    + H_STATUS_LINE
    + 6.0 * SECTION_GAP;

pub const TIER1_STACK_NEEDED_H: f32 =
    H_BRAND + H_SOURCE_TOGGLE + H_BUFFER + H_EXPORT + H_MORE_BTN + H_METER + 5.0 * SECTION_GAP;

/// A left drag outside a playing loop that scrubs the captured audio under the fixed loop.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoopSlide {
    /// Pointer position (normalized buffer time) where the drag started.
    pub anchor: f32,
    /// Frames of rotation already applied by this drag.
    pub applied: i64,
}

pub struct EditorState {
    pub ring: Arc<Mutex<RingBuffer>>,
    /// Small stand-in ring used while a scrub bake runs outside the shared lock.
    spare_ring: Option<RingBuffer>,
    /// Selection as normalized 0..1 over the filled buffer (start, end).
    pub selection: Option<(f32, f32)>,
    pub drag_anchor: Option<f32>,
    /// A left press landed inside the selection: a drag from there drags the clip out.
    pub selection_body_press: bool,
    /// A left press landed on a selection edge: the drag resizes the selection, and a running
    /// loop follows the new brace live.
    pub edge_drag: bool,
    /// Set while a drag outside the brace is scrubbing the audio under the loop.
    pub loop_slide: Option<LoopSlide>,
    /// Waveform view range in normalized buffer coordinates; may extend beyond 0.0..=1.0.
    pub view_range: (f32, f32),
    pub is_panning: bool,
    pub pan_start_pos: Option<f32>,
    pub pan_start_range: (f32, f32),
    /// Right-button press origin and whether it has moved far enough to count as a pan.
    pub sec_press: Option<(egui::Pos2, bool)>,
    pub status: String,
    pub freeze_view: bool,
    pub frozen_peaks: Option<Vec<(f32, f32)>>,
    pub input_source: AudioInputSource,
    pub active_links: Vec<(String, String)>,
    pub always_on_top: bool,
    /// A dropped audio clip decoding on a background thread, if any.
    pub pending_clip_load: Option<crate::clips::PendingClipLoad>,
    /// Whether a native file drag is hovering over the window.
    pub drop_hover: bool,
}

impl EditorState {
    pub fn new(ring: Arc<Mutex<RingBuffer>>) -> Self {
        Self {
            ring,
            spare_ring: None,
            selection: None,
            drag_anchor: None,
            selection_body_press: false,
            edge_drag: false,
            loop_slide: None,
            view_range: (0.0, 1.0),
            is_panning: false,
            pan_start_pos: None,
            pan_start_range: (0.0, 1.0),
            sec_press: None,
            status: "Ready - System Audio".to_string(),
            freeze_view: false,
            frozen_peaks: None,
            input_source: AudioInputSource::SystemAudio,
            active_links: Vec::new(),
            always_on_top: true,
            pending_clip_load: None,
            drop_hover: false,
        }
    }
}

/// Apply duration param to the ring without reallocating (SPEC duration change).
pub fn apply_duration(ring: &mut RingBuffer, seconds: f32) {
    let _ = ring.set_duration_rt_safe(BufferDuration::new(seconds));
}

/// Region the transport auditions: the selection when there is one, else the whole capture.
pub fn playback_bounds(selection: Option<(f32, f32)>) -> (f32, f32) {
    match selection {
        Some((a, b)) => (a.min(b), a.max(b)),
        None => (0.0, 1.0),
    }
}

/// Transport play/pause. Pause while audio is running; otherwise audition the selection (or the
/// whole capture when nothing is selected), resuming from the parked playhead when it still sits
/// inside that region.
///
/// Recording is held still while playback runs, so this auditions exactly what was captured.
pub fn toggle_playback(ed: &mut EditorState) -> String {
    let playing = ed.ring.lock().is_playing();
    if playing {
        pause_playback_off_lock(ed);
        return "Paused".to_string();
    }
    let mut ring = ed.ring.lock();
    let (start, end) = playback_bounds(ed.selection);
    let from = ring
        .playhead_fraction()
        .filter(|pos| *pos >= start && *pos < end)
        .unwrap_or(start);
    let started = if ed.selection.is_some() {
        ring.loop_range(start, end, from)
    } else {
        ring.play_range(from, end)
    };
    if started {
        "Playing".to_string()
    } else {
        "Nothing recorded yet.".to_string()
    }
}

/// Pause playback without holding the ring lock across a scrub bake.
///
/// A scrub rotation touches up to the whole capture. `process()` shares this lock, so doing that
/// under it can stall the audio callback. When a rotation is pending, the audio thread records
/// into a small parking ring while the bake runs unlocked; those frames are appended afterwards.
pub(crate) fn pause_playback_off_lock(ed: &mut EditorState) {
    let mut guard = ed.ring.lock();
    if guard.shift_frames() == 0 {
        guard.pause_playback();
        return;
    }

    let sample_rate = guard.sample_rate();
    let paused = guard.is_paused();
    let mut parking = match ed.spare_ring.take() {
        Some(mut spare) if (spare.sample_rate() - sample_rate).abs() < 1.0 => {
            spare.clear();
            spare
        }
        _ => RingBuffer::new(sample_rate, BufferDuration::new(SCRUB_PARKING_SECONDS)),
    };
    parking.set_paused(paused);
    let mut baked = std::mem::replace(&mut *guard, parking);
    drop(guard);

    baked.bake_scrub();
    baked.pause_playback();

    // Reattach the baked ring and append anything recorded into the parking ring meanwhile.
    let mut guard = ed.ring.lock();
    let parking = &mut *guard;
    let recorded = parking.filled_frames();
    let was_paused = baked.is_paused();
    baked.set_paused(false);
    for i in 0..recorded {
        if let Some((left, right)) = parking.read_logical(i) {
            baked.write_frame(left, right);
        }
    }
    baked.set_paused(was_paused);
    let parking = std::mem::replace(&mut *guard, baked);
    drop(guard);
    ed.spare_ring = Some(parking);
}

pub fn create(
    params: Arc<PirateSamplerParams>,
    editor_state: Arc<EguiState>,
    shared: Arc<Mutex<EditorState>>,
) -> Option<Box<dyn Editor>> {
    const {
        assert!(
            SIDE_W + GRIP_STRIP_W + GRIP_STRIP_RIGHT_W + MIN_WAVEFORM_W + HORIZONTAL_MARGINS
                <= WINDOW_W
        );
        assert!((WAVEFORM_H - (WINDOW_H - VERTICAL_MARGINS)).abs() < f32::EPSILON);
    }

    let initial_window_size = editor_state.size();
    create_egui_editor(
        editor_state,
        (),
        |egui_ctx, _| {
            theme::apply(egui_ctx);
            #[cfg(target_os = "linux")]
            if crate::is_standalone() {
                crate::ableton_drag::start();
            }
        },
        move |egui_ctx, setter, _state| {
            theme::apply(egui_ctx);

            #[cfg(target_os = "linux")]
            if let Some(window_id) = nih_plug_egui::parent_x11_window() {
                crate::chrome::attach(window_id, initial_window_size.0, initial_window_size.1);
                crate::ableton_drag::set_window(window_id);
            }
            crate::chrome::pump_move();
            crate::chrome::pump_resize();
            crate::chrome::pump_dock();
            egui_ctx.request_repaint_after(std::time::Duration::from_millis(33));

            let mut ed = shared.lock();

            let dropped = nih_plug::editor::take_dropped_files();
            if !dropped.is_empty() {
                let status = crate::clips::start_dropped_load(&mut ed, dropped);
                ed.status = status;
            }
            match crate::clips::poll_dropped_load(&mut ed) {
                Some(crate::clips::DropLoadOutcome::Loaded(status)) => {
                    set_params_pause(setter, &params, true);
                    ed.status = status;
                }
                Some(crate::clips::DropLoadOutcome::Failed(status)) => {
                    ed.status = status;
                }
                None => {}
            }
            ed.drop_hover = nih_plug::editor::drag_hover();

            let (is_empty, (peak_l, peak_r)) = {
                let mut ring = ed.ring.lock();
                let p = ring.read_and_decay_peak();
                (ring.is_empty(), p)
            };
            let peak = peak_l.max(peak_r);
            let db = if peak > 1e-4 {
                20.0 * peak.log10()
            } else {
                -96.0
            };

            let hold_id = egui::Id::new("pirate_peak_hold_norm");
            let cur_norm = ((db + 55.0) / 55.0).clamp(0.0, 1.0);
            let peak_hold_norm = egui_ctx.data_mut(|d| {
                let prev = d.get_temp::<f32>(hold_id).unwrap_or(0.0);
                let next = if cur_norm >= prev {
                    cur_norm
                } else {
                    (prev - 0.008).max(cur_norm)
                };
                d.insert_temp(hold_id, next);
                next
            });

            handle_keyboard_shortcuts(egui_ctx, setter, &params, &mut ed);

            let paused = params.pause.value();

            // Strip-height windows (e.g. docked in Bitwig's 28 px title bar) need almost all
            // of their height for the single row of source buttons.
            let side_margin_v: i8 = if egui_ctx.screen_rect().height() < 40.0 {
                2
            } else {
                6
            };
            // Shown before the side panel so it sits outermost, on the window's right edge.
            draw_grip_strip(egui_ctx, crate::chrome::ResizeEdge::Right);
            egui::SidePanel::right("side_panel")
                .resizable(false)
                .exact_width(SIDE_W)
                .show_separator_line(false)
                .frame(
                    egui::Frame::new()
                        .fill(theme::panel())
                        .inner_margin(egui::Margin::symmetric(10, side_margin_v)),
                )
                .show(egui_ctx, |ui| {
                    draw_side_panel(
                        ui,
                        egui_ctx,
                        setter,
                        &params,
                        &mut ed,
                        db,
                        cur_norm,
                        peak_hold_norm,
                    );
                });

            draw_grip_strip(egui_ctx, crate::chrome::ResizeEdge::Left);

            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(theme::panel())
                        .inner_margin(egui::Margin::ZERO),
                )
                .show(egui_ctx, |ui| {
                    let wave_card_h = ui.available_height().max(16.0);
                    draw_waveform_card(ui, &mut ed, wave_card_h, is_empty, paused);
                });
        },
    )
}

fn set_params_pause(setter: &ParamSetter, params: &Arc<PirateSamplerParams>, paused: bool) {
    if params.pause.value() == paused {
        return;
    }
    setter.begin_set_parameter(&params.pause);
    setter.set_parameter(&params.pause, paused);
    setter.end_set_parameter(&params.pause);
}

fn handle_keyboard_shortcuts(
    egui_ctx: &egui::Context,
    setter: &ParamSetter,
    params: &Arc<PirateSamplerParams>,
    ed: &mut EditorState,
) {
    if egui_ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Middle)) {
        let paused = params.pause.value();
        setter.begin_set_parameter(&params.pause);
        setter.set_parameter(&params.pause, !paused);
        setter.end_set_parameter(&params.pause);
        ed.status = if !paused {
            "Paused".to_string()
        } else {
            "Resumed".to_string()
        };
    }
    if egui_ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        ed.selection = None;
    }
    if egui_ctx.input(|i| i.key_pressed(egui::Key::H)) {
        ed.freeze_view = !ed.freeze_view;
        if !ed.freeze_view {
            ed.frozen_peaks = None;
        }
    }
    // Lowercase `t` swaps between the vintage artwork theme and the monochrome theme.
    if egui_ctx.input(|i| i.key_pressed(egui::Key::T) && !i.modifiers.shift) {
        theme::toggle();
        egui_ctx.request_repaint();
    }

    let num_shortcuts = [
        (egui::Key::Num1, 0.10),
        (egui::Key::Num2, 0.20),
        (egui::Key::Num3, 0.30),
        (egui::Key::Num4, 0.40),
        (egui::Key::Num5, 0.50),
        (egui::Key::Num6, 0.60),
        (egui::Key::Num7, 0.70),
        (egui::Key::Num8, 0.80),
        (egui::Key::Num9, 0.90),
        (egui::Key::Num0, 1.00),
    ];
    for (key, frac) in num_shortcuts {
        if egui_ctx.input(|i| i.key_pressed(key)) {
            ed.selection = Some((1.0 - frac, 1.0));
        }
    }

    let quit_shortcut = egui_ctx
        .input(|i| (i.modifiers.command || i.modifiers.ctrl) && i.key_pressed(egui::Key::Q));
    if quit_shortcut {
        crate::chrome::quit();
    }

    let copy_shortcut = egui_ctx
        .input(|i| (i.modifiers.command || i.modifiers.ctrl) && i.key_pressed(egui::Key::C));
    if copy_shortcut && ed.selection.is_some() {
        ed.status = copy_selection_to_clipboard(ed, egui_ctx);
    }
}

/// A grab strip on the window's left or right edge. The whole strip is the resize handle: drag
/// it sideways to move that edge (the opposite edge stays put) and down/up for the height. The
/// two strips are identical.
fn draw_grip_strip(egui_ctx: &egui::Context, edge: crate::chrome::ResizeEdge) {
    use crate::chrome::ResizeEdge;
    let (panel, width, columns, cursor): (_, _, &[f32], _) = match edge {
        ResizeEdge::Left => (
            egui::SidePanel::left("grip_strip"),
            GRIP_STRIP_W,
            &[-2.0, 2.0],
            egui::CursorIcon::ResizeNeSw,
        ),
        ResizeEdge::Right => (
            egui::SidePanel::right("grip_strip_right"),
            GRIP_STRIP_RIGHT_W,
            &[-2.0, 2.0],
            egui::CursorIcon::ResizeNwSe,
        ),
    };
    panel
        .resizable(false)
        .exact_width(width)
        .show_separator_line(false)
        .frame(
            egui::Frame::new()
                .fill(theme::panel())
                .inner_margin(egui::Margin::ZERO),
        )
        .show(egui_ctx, |ui| {
            let rect = ui.max_rect();
            let resp = ui.interact(rect, ui.id().with("grip_strip"), egui::Sense::drag());
            let active = resp.hovered() || resp.dragged();
            if active {
                ui.ctx().set_cursor_icon(cursor);
            }
            if resp.drag_started()
                || (resp.contains_pointer() && ui.input(|i| i.pointer.primary_pressed()))
            {
                crate::chrome::begin_resize(edge);
            }

            // Knurled grip: columns of dots down the strip's full height.
            let colour = if active {
                theme::text()
            } else {
                theme::muted()
            };
            let painter = ui.painter();
            let pitch = 4.0;
            let rows = ((rect.height() - 6.0) / pitch).floor().max(1.0) as usize;
            let top = rect.center().y - (rows - 1) as f32 * pitch * 0.5;
            for row in 0..rows {
                let y = top + row as f32 * pitch;
                for &dx in columns {
                    painter.circle_filled(egui::pos2(rect.center().x + dx, y), 0.9, colour);
                }
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn draw_side_panel(
    ui: &mut egui::Ui,
    egui_ctx: &egui::Context,
    setter: &ParamSetter,
    params: &Arc<PirateSamplerParams>,
    ed: &mut EditorState,
    db: f32,
    cur_norm: f32,
    peak_hold_norm: f32,
) {
    ui.spacing_mut().item_spacing = egui::vec2(6.0, SECTION_GAP);
    // Extend the faceplate into the frame margins without changing the control layout.
    let panel_rect = ui.max_rect().expand2(egui::vec2(10.0, 6.0));
    let painter = ui
        .painter()
        .with_clip_rect(panel_rect.intersect(ui.ctx().screen_rect()));
    if theme::is_monochrome() {
        // The monochrome theme is flat: no veneer behind the controls.
        painter.rect_filled(panel_rect, egui::CornerRadius::ZERO, theme::panel());
    } else {
        let metal = hardware_texture(
            ui,
            "hardware_metal",
            include_bytes!("../../../assets/metal-tile.png"),
            egui::TextureOptions::LINEAR,
        );
        // Tile at native 512px so the side panel is covered by a single seamless draw.
        let tile_size = 512.0_f32;
        let mut y = panel_rect.top();
        while y < panel_rect.bottom() {
            let mut x = panel_rect.left();
            while x < panel_rect.right() {
                let tile =
                    egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(tile_size, tile_size));
                painter.image(
                    metal.id(),
                    tile,
                    egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
                x += tile_size;
            }
            y += tile_size;
        }
    }

    // Keep the veneer flush to the window edge: no inset outline, bright rim,
    // or edge screws that make the backplate read like a card on top of a card.
    let avail_h = ui.available_height();
    let full_w = ui.available_width();

    let bg_drag = ui.interact(
        ui.max_rect(),
        ui.id().with("panel_bg_drag"),
        egui::Sense::drag(),
    );
    if panel_background_starts_move(&bg_drag) {
        crate::chrome::begin_move();
    }

    let overflow_tier1 = avail_h < FULL_STACK_NEEDED_H;
    let overflow_tier2 = avail_h < TIER1_STACK_NEEDED_H;
    let compact = avail_h < 120.0;
    let logo_only = avail_h < 200.0;

    if ui.available_height() >= if compact { 48.0_f32 } else { H_BRAND } {
        let brand_h = if compact { 18.0 } else { H_BRAND };
        let (brand_rect, _) =
            ui.allocate_exact_size(egui::vec2(full_w, brand_h), egui::Sense::hover());
        let (badge_w, badge_h) = if compact { (19.0, 16.0) } else { (26.0, 22.0) };
        let dock_rect = egui::Rect::from_min_size(
            egui::pos2(brand_rect.left(), brand_rect.center().y - DOCK_BTN * 0.5),
            egui::vec2(DOCK_BTN, DOCK_BTN),
        );
        draw_dock_button(ui, dock_rect, "brand_dock_btn", ed);
        let badge_rect = egui::Rect::from_min_size(
            egui::pos2(
                dock_rect.right() + DOCK_BTN_GAP,
                brand_rect.center().y - badge_h * 0.5,
            ),
            egui::vec2(badge_w, badge_h),
        );
        draw_logo_mark(ui, ui.painter(), badge_rect);
        // Drawn below, once the header buttons are placed, and only if it fits before them.
        let show_brand_text = !compact && !logo_only;

        let btn_dim = if compact { 14.0 } else { 16.0 };
        let btn_size = egui::vec2(btn_dim, btn_dim);
        // Standalone only: the close button sits rightmost, then minimize, then More.
        let close_btn = crate::is_standalone().then(|| {
            egui::Rect::from_center_size(
                egui::pos2(brand_rect.right() - btn_dim * 0.5, brand_rect.center().y),
                btn_size,
            )
        });
        let min_right = close_btn.map_or(brand_rect.right(), |r| r.left() - 4.0);
        let min_btn = egui::Rect::from_center_size(
            egui::pos2(min_right - btn_dim * 0.5, brand_rect.center().y),
            btn_size,
        );
        let more_btn = egui::Rect::from_center_size(
            egui::pos2(min_btn.left() - 4.0 - btn_dim * 0.5, brand_rect.center().y),
            btn_size,
        );
        // Starts at the logo so a press on the stick button never begins a window move.
        let drag_rect = egui::Rect::from_min_max(
            egui::pos2(badge_rect.left(), brand_rect.top()),
            egui::pos2(
                (more_btn.left() - 4.0).max(brand_rect.left()),
                brand_rect.max.y,
            ),
        );
        let drag_resp = ui.interact(drag_rect, ui.id().with("brand_drag"), egui::Sense::drag());
        if drag_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        if drag_resp.drag_started()
            || (drag_resp.contains_pointer() && ui.input(|i| i.pointer.primary_pressed()))
        {
            crate::chrome::begin_move();
        }

        if show_brand_text {
            let galley = ui.painter().layout_no_wrap(
                "PIRATE SAMPLER".to_string(),
                theme::font_small(),
                theme::text(),
            );
            let text_left = badge_rect.right() + 6.0;
            let room = more_btn.left() - 4.0 - text_left;
            if galley.size().x <= room {
                ui.painter().galley(
                    egui::pos2(text_left, brand_rect.center().y - galley.size().y * 0.5),
                    galley,
                    theme::text(),
                );
            } else {
                // Too narrow for one line next to the header buttons: stack it as a two-line
                // badge label instead of dropping it.
                let font = egui::FontId::proportional(9.0);
                let lines = ["PIRATE", "SAMPLER"].map(|word| {
                    ui.painter()
                        .layout_no_wrap(word.to_string(), font.clone(), theme::text())
                });
                if lines.iter().all(|g| g.size().x <= room) {
                    let line_h = lines[0].size().y - 1.0;
                    let top = brand_rect.center().y - line_h;
                    for (i, galley) in lines.into_iter().enumerate() {
                        ui.painter().galley(
                            egui::pos2(text_left, top + i as f32 * line_h),
                            galley,
                            theme::text(),
                        );
                    }
                }
            }
        }

        draw_header_more_menu(ui, more_btn, egui_ctx, setter, params, ed);

        if draw_minimize_button(ui, min_btn, "minimize_btn") {
            crate::chrome::minimize();
        }
        if let Some(close_btn) = close_btn {
            if draw_close_button(ui, close_btn, "close_btn") {
                crate::chrome::quit();
            }
        }
    }

    // Pinned System Audio and Microphone buttons (always visible: stacked when tall enough, side-by-side when reduced to one button row)
    let has_top_brand = avail_h >= if compact { 48.0_f32 } else { H_BRAND };
    // The gain knob lives on the buffer row when that row is shown; otherwise it moves onto the
    // source-button row, so it is on screen at every window size.
    let buffer_inline = !compact && !overflow_tier2;
    let knob_on_source_row = !buffer_inline;
    if ui.available_height() >= H_SOURCE_TOGGLE && !compact {
        draw_stacked_source_toggle(ui, setter, params, ed, full_w, knob_on_source_row);
    } else if ui.available_height() >= 20.0 {
        if !has_top_brand {
            // Center the single control row vertically in the available panel space
            let seg_h = 24.0_f32.min(ui.available_height());
            let rem_h = (ui.available_height() - seg_h).max(0.0);
            if rem_h > 1.0 {
                ui.add_space((rem_h * 0.5).floor());
            }
        }
        draw_side_by_side_source_toggle(
            ui,
            setter,
            params,
            ed,
            full_w,
            !has_top_brand,
            knob_on_source_row,
        );
    }

    // Buffer slider inline when window is tall enough
    if buffer_inline && ui.available_height() >= H_BUFFER {
        draw_buffer_section(ui, setter, params, full_w);
    }

    // Original transport buttons inline when window is at full height (else folded into More)
    if !compact && !overflow_tier1 && ui.available_height() >= H_TRANSPORT {
        draw_transport_group(ui, egui_ctx, setter, params, ed, full_w);
    }

    // Export WAV button inline when tall enough
    let has_sel = ed.selection.is_some();
    if !compact
        && !overflow_tier1
        && ui.available_height() >= H_EXPORT
        && draw_export_button(ui, full_w, H_EXPORT, has_sel)
    {
        ed.status = export_selection(ed);
    }

    if !compact && ui.available_height() >= H_METER {
        draw_meter_section(ui, full_w, db, cur_norm, peak_hold_norm);
    }

    if !compact && !overflow_tier1 && ui.available_height() >= H_STATUS_LINE {
        draw_single_line_status(ui, full_w, &ed.status);
    }

    let rest = ui.available_rect_before_wrap();
    if rest.height() >= 4.0 && rest.width() >= 20.0 {
        let resp = ui.interact(rest, ui.id().with("panel_drag"), egui::Sense::drag());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        if resp.drag_started() {
            crate::chrome::begin_move();
        }
    }
}

fn panel_background_starts_move(response: &egui::Response) -> bool {
    response.drag_started_by(egui::PointerButton::Primary)
}

fn draw_header_more_menu(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    egui_ctx: &egui::Context,
    setter: &ParamSetter,
    params: &Arc<PirateSamplerParams>,
    ed: &mut EditorState,
) {
    let id = ui.id().with("header_more_btn");
    let resp = ui.interact(rect, id, egui::Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let popup_id = id.with("popup");
    if resp.clicked() {
        ui.memory_mut(|mem| mem.toggle_popup(popup_id));
    }

    let is_open = ui.memory(|mem| mem.is_popup_open(popup_id));
    crate::chrome::ensure_min_height(if is_open { Some(340) } else { None });

    let painter = ui.painter();
    let (fill, stroke) = if is_open || resp.hovered() {
        (theme::hover_fill(), theme::text())
    } else {
        (Color32::TRANSPARENT, theme::stroke())
    };
    painter.rect_filled(rect, egui::CornerRadius::same(0), fill);
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(0),
        egui::Stroke::new(1.0_f32, stroke),
        egui::StrokeKind::Inside,
    );

    let tri_col = if is_open || resp.hovered() {
        theme::text()
    } else {
        theme::muted()
    };
    let c = rect.center();
    let tri_w = 3.5_f32;
    let tri_h = 3.2_f32;
    painter.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(c.x - tri_w, c.y - tri_h * 0.5),
            egui::pos2(c.x + tri_w, c.y - tri_h * 0.5),
            egui::pos2(c.x, c.y + tri_h * 0.5),
        ],
        tri_col,
        egui::Stroke::NONE,
    ));

    egui::popup::popup_below_widget(
        ui,
        popup_id,
        &resp,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            let item_w = 156.0_f32;
            ui.set_min_width(item_w);
            ui.set_max_width(item_w);
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 5.0);

            let btn_h = 24.0;

            // 1. Buffer duration slider
            draw_buffer_section(ui, setter, params, item_w);

            ui.separator();

            // 2. All original buttons as a clean vertical list (no scrollbar needed)
            let paused = params.pause.value();
            let pause_label = if paused { "Resume" } else { "Pause" };
            let (r0, _) = ui.allocate_exact_size(egui::vec2(item_w, btn_h), egui::Sense::hover());
            if draw_transport_button_in_rect(ui, r0, "menu_pause", pause_label, true, paused) {
                setter.begin_set_parameter(&params.pause);
                setter.set_parameter(&params.pause, !paused);
                setter.end_set_parameter(&params.pause);
            }

            let freeze_label = if ed.freeze_view {
                "Unfreeze (H)"
            } else {
                "Freeze (H)"
            };
            let (r1, _) = ui.allocate_exact_size(egui::vec2(item_w, btn_h), egui::Sense::hover());
            if draw_transport_button_in_rect(
                ui,
                r1,
                "menu_freeze",
                freeze_label,
                true,
                ed.freeze_view,
            ) {
                ed.freeze_view = !ed.freeze_view;
                if !ed.freeze_view {
                    ed.frozen_peaks = None;
                }
            }

            let has_sel = ed.selection.is_some();
            let (r2, _) = ui.allocate_exact_size(egui::vec2(item_w, btn_h), egui::Sense::hover());
            if draw_transport_button_in_rect(ui, r2, "menu_copy", "Copy", has_sel, false) {
                ed.status = copy_selection_to_clipboard(ed, egui_ctx);
                ui.memory_mut(|mem| mem.close_popup());
            }

            let (r3, _) = ui.allocate_exact_size(egui::vec2(item_w, btn_h), egui::Sense::hover());
            if draw_transport_button_in_rect(ui, r3, "menu_clips", "Clips", true, false) {
                ed.status = open_clips_folder();
                ui.memory_mut(|mem| mem.close_popup());
            }

            if draw_export_button(ui, item_w, H_EXPORT, has_sel) {
                ed.status = export_selection(ed);
                ui.memory_mut(|mem| mem.close_popup());
            }

            ui.separator();

            // 3. Settings
            ui.label(
                egui::RichText::new("SETTINGS")
                    .font(theme::font_tiny())
                    .color(theme::muted()),
            );
            let aot_label = if ed.always_on_top {
                "Always on Top: ON"
            } else {
                "Always on Top: OFF"
            };
            let (r_aot, _) =
                ui.allocate_exact_size(egui::vec2(item_w, btn_h), egui::Sense::hover());
            if draw_transport_button_in_rect(
                ui,
                r_aot,
                "menu_aot",
                aot_label,
                true,
                ed.always_on_top,
            ) {
                ed.always_on_top = !ed.always_on_top;
                crate::chrome::set_always_on_top(ed.always_on_top);
                ed.status = if ed.always_on_top {
                    "Always on Top: ON".to_string()
                } else {
                    "Always on Top: OFF".to_string()
                };
            }

            if crate::is_standalone() {
                ui.separator();
                let (r_quit, _) =
                    ui.allocate_exact_size(egui::vec2(item_w, btn_h), egui::Sense::hover());
                if draw_transport_button_in_rect(
                    ui,
                    r_quit,
                    "menu_quit",
                    "Quit (Ctrl+Q)",
                    true,
                    false,
                ) {
                    crate::chrome::quit();
                }
            }

            ui.separator();
            draw_single_line_status(ui, item_w, &ed.status);
        },
    );
}

/// The stick/unstick button: docks the window into Bitwig's top strip at the slim height, or
/// pops it back out. A pushpin, pressed in and lit while docked, tilted and dim while free.
fn draw_dock_button(ui: &mut egui::Ui, rect: egui::Rect, id: &str, ed: &mut EditorState) {
    let docked = crate::chrome::is_docked();
    let resp = ui.interact(rect, ui.id().with(id), egui::Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.clicked() {
        ed.status = match crate::chrome::toggle_dock() {
            crate::chrome::DockToggle::Docked => "Stuck to Bitwig".to_string(),
            crate::chrome::DockToggle::Undocked => "Unstuck from Bitwig".to_string(),
            crate::chrome::DockToggle::HostNotFound => "Bitwig window not found".to_string(),
        };
    }

    let painter = ui.painter();
    let (fill, stroke) = if resp.hovered() {
        (theme::hover_fill(), theme::text())
    } else {
        (Color32::TRANSPARENT, theme::stroke())
    };
    painter.rect_filled(rect, egui::CornerRadius::same(0), fill);
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(0),
        egui::Stroke::new(1.0_f32, stroke),
        egui::StrokeKind::Inside,
    );

    let colour = if docked {
        theme::accent()
    } else if resp.hovered() {
        theme::text()
    } else {
        theme::muted()
    };
    // Pushpin: round head, short needle. Upright when docked, leaning when free.
    let lean = if docked { 0.0_f32 } else { 0.6_f32 };
    let (sin, cos) = lean.sin_cos();
    let c = rect.center();
    let along = |d: f32| egui::pos2(c.x + d * sin, c.y + d * cos);
    let scale = rect.height() / 14.0;
    painter.circle_filled(along(-2.0 * scale), 2.6 * scale, colour);
    painter.line_segment(
        [along(-scale), along(4.5 * scale)],
        egui::Stroke::new(1.3_f32, colour),
    );
    if docked {
        // The surface it is pinned into.
        painter.line_segment(
            [
                egui::pos2(c.x - 3.5 * scale, c.y + 4.5 * scale),
                egui::pos2(c.x + 3.5 * scale, c.y + 4.5 * scale),
            ],
            egui::Stroke::new(1.0_f32, colour),
        );
    }
}

/// The app's own close button (the frameless window has no title bar): an X, styled like the
/// minimize button.
fn draw_close_button(ui: &mut egui::Ui, rect: egui::Rect, id: &str) -> bool {
    let resp = ui.interact(rect, ui.id().with(id), egui::Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let painter = ui.painter();
    let (fill, stroke) = if resp.hovered() {
        (theme::hover_fill(), theme::text())
    } else {
        (Color32::TRANSPARENT, theme::stroke())
    };
    painter.rect_filled(rect, egui::CornerRadius::same(0), fill);
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(0),
        egui::Stroke::new(1.0_f32, stroke),
        egui::StrokeKind::Inside,
    );
    let arm = (rect.width() * 0.22).clamp(2.0, 3.5);
    let c = rect.center();
    let colour = if resp.hovered() {
        theme::danger()
    } else {
        theme::muted()
    };
    let cross = egui::Stroke::new(1.5_f32, colour);
    painter.line_segment(
        [c + egui::vec2(-arm, -arm), c + egui::vec2(arm, arm)],
        cross,
    );
    painter.line_segment(
        [c + egui::vec2(-arm, arm), c + egui::vec2(arm, -arm)],
        cross,
    );
    resp.clicked()
}

fn draw_minimize_button(ui: &mut egui::Ui, rect: egui::Rect, id: &str) -> bool {
    let resp = ui.interact(rect, ui.id().with(id), egui::Sense::click());
    let painter = ui.painter();
    let (fill, stroke) = if resp.hovered() {
        (theme::hover_fill(), theme::text())
    } else {
        (Color32::TRANSPARENT, theme::stroke())
    };
    painter.rect_filled(rect, egui::CornerRadius::same(0), fill);
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(0),
        egui::Stroke::new(1.0_f32, stroke),
        egui::StrokeKind::Inside,
    );
    let glyph = (rect.width() * 0.28).clamp(2.0, 4.0);
    let cy = rect.center().y;
    painter.line_segment(
        [
            egui::pos2(rect.center().x - glyph, cy),
            egui::pos2(rect.center().x + glyph, cy),
        ],
        egui::Stroke::new(
            1.5_f32,
            if resp.hovered() {
                theme::text()
            } else {
                theme::muted()
            },
        ),
    );
    resp.clicked()
}

/// Decode an embedded PNG and upload it as a texture, cached by `name`.
///
/// Dimensions come from the file itself. The previous pipeline embedded
/// headerless `.rgba` dumps and hardcoded the size at every call site, where
/// the only validation was `from_rgba_unmultiplied`'s `w * h * 4 == len`
/// assert. That assert is blind to any mistake preserving the total byte count
/// -- swapping width and height, or reflowing a filmstrip into a grid -- so a
/// wrong asset rendered as a scrambled panel rather than failing loudly.
///
/// `options` is explicit because it is not one-size-fits-all: sprite sheets
/// need NEAREST, so sampling near a cell edge cannot bleed in the neighbouring
/// frame, while continuous artwork wants LINEAR.
fn hardware_texture(
    ui: &egui::Ui,
    name: &'static str,
    png_bytes: &'static [u8],
    options: egui::TextureOptions,
) -> egui::TextureHandle {
    let id = egui::Id::new(name);
    if let Some(handle) = ui
        .ctx()
        .data(|data| data.get_temp::<egui::TextureHandle>(id))
    {
        return handle;
    }
    let decoded = image::load_from_memory(png_bytes)
        .unwrap_or_else(|err| panic!("{name}: embedded PNG failed to decode: {err}"))
        .to_rgba8();
    let size = [decoded.width() as usize, decoded.height() as usize];
    let color_image = egui::ColorImage::from_rgba_unmultiplied(size, decoded.as_raw());
    let handle = ui.ctx().load_texture(name, color_image, options);
    ui.ctx()
        .data_mut(|data| data.insert_temp(id, handle.clone()));
    handle
}

fn draw_logo_mark(ui: &egui::Ui, painter: &egui::Painter, badge_rect: egui::Rect) {
    // 56 x 48 RGBA buffer rasterized directly with safe margins for retina clarity
    const RAW_LOGO_RGBA: &[u8] = include_bytes!("m-and-bones.rgba");
    let tex_id = egui::Id::new("pirate_sampler_m_bones_logo_tex");
    let cached = ui.ctx().data(|d| d.get_temp::<egui::TextureHandle>(tex_id));
    let texture = match cached {
        Some(handle) => handle,
        None => {
            let image = egui::ColorImage::from_rgba_unmultiplied([56, 48], RAW_LOGO_RGBA);
            let handle = ui.ctx().load_texture(
                "pirate_sampler_m_bones_logo",
                image,
                egui::TextureOptions::LINEAR,
            );
            ui.ctx().data_mut(|d| d.insert_temp(tex_id, handle.clone()));
            handle
        }
    };

    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    // The white mark washes out on the silver faceplate, so lift it off the panel: a soft drop
    // shadow, then a thin dark outline (the mark's own silhouette, tinted dark and nudged a
    // fraction of a pixel each way), then the mark itself on top.
    let px = (badge_rect.height() / 24.0).clamp(0.6, 1.2);
    painter.image(
        texture.id(),
        badge_rect.translate(egui::vec2(1.0, 1.4) * px),
        uv,
        Color32::from_black_alpha(110),
    );
    for offset in [
        egui::vec2(-0.7, 0.0),
        egui::vec2(0.7, 0.0),
        egui::vec2(0.0, -0.7),
        egui::vec2(0.0, 0.7),
    ] {
        painter.image(
            texture.id(),
            badge_rect.translate(offset * px),
            uv,
            Color32::from_rgba_unmultiplied(28, 30, 36, 170),
        );
    }
    painter.image(texture.id(), badge_rect, uv, Color32::WHITE);
}

/// Gap between the gain knob and the source buttons when they share a row.
const KNOB_ROW_GAP: f32 = 4.0;

fn draw_stacked_source_toggle(
    ui: &mut egui::Ui,
    setter: &ParamSetter,
    params: &Arc<PirateSamplerParams>,
    ed: &mut EditorState,
    width: f32,
    with_knob: bool,
) {
    let seg_h = 24.0;
    let gap = 6.0;
    let (container_rect, _) =
        ui.allocate_exact_size(egui::vec2(width, seg_h * 2.0 + gap), egui::Sense::hover());

    // With the knob, it sits on the left, centred on the pair, and the buttons narrow to fit.
    let knob_w = if with_knob {
        GAIN_KNOB_SIZE + KNOB_ROW_GAP
    } else {
        0.0
    };
    let buttons_left = container_rect.left() + knob_w;
    let buttons_w = (width - knob_w).max(40.0);
    let sys_rect = egui::Rect::from_min_size(
        egui::pos2(buttons_left, container_rect.top()),
        egui::vec2(buttons_w, seg_h),
    );
    let mic_rect = egui::Rect::from_min_size(
        egui::pos2(buttons_left, container_rect.top() + seg_h + gap),
        egui::vec2(buttons_w, seg_h),
    );
    if with_knob {
        let center = egui::pos2(
            container_rect.left() + GAIN_KNOB_RADIUS,
            container_rect.center().y,
        );
        draw_playback_gain(ui, setter, params, center, false);
    }

    if draw_transport_button_in_rect(
        ui,
        sys_rect,
        "src_sys",
        "System Audio",
        true,
        ed.input_source == AudioInputSource::SystemAudio,
    ) && ed.input_source != AudioInputSource::SystemAudio
    {
        ed.input_source = AudioInputSource::SystemAudio;
        ed.status = switch_input_source(&mut ed.active_links, AudioInputSource::SystemAudio);
    }
    if draw_transport_button_in_rect(
        ui,
        mic_rect,
        "src_mic",
        "Microphone",
        true,
        ed.input_source == AudioInputSource::Microphone,
    ) && ed.input_source != AudioInputSource::Microphone
    {
        ed.input_source = AudioInputSource::Microphone;
        ed.status = switch_input_source(&mut ed.active_links, AudioInputSource::Microphone);
    }
}

fn draw_side_by_side_source_toggle(
    ui: &mut egui::Ui,
    setter: &ParamSetter,
    params: &Arc<PirateSamplerParams>,
    ed: &mut EditorState,
    width: f32,
    show_inline_logo: bool,
    with_knob: bool,
) {
    let seg_h = 24.0_f32.min(ui.available_height());
    let gap = 6.0;
    let (row_rect, _) = ui.allocate_exact_size(egui::vec2(width, seg_h), egui::Sense::hover());

    // Inline-logo rows right-align both source buttons so the logo badge and gain knob fit to
    // their left; otherwise the pair fills the width left over by the knob, if it is here.
    let knob_w = if with_knob && !show_inline_logo {
        GAIN_KNOB_SIZE + KNOB_ROW_GAP
    } else {
        0.0
    };
    let half = if show_inline_logo {
        seg_h
    } else {
        ((row_rect.width() - knob_w - gap) * 0.5).max(20.0)
    };
    // Single-row (docked) layout: stick button, logo, knob and the two source buttons spread
    // across the row with equal gaps between them and at both ends.
    let badge_w = (seg_h * (52.0 / 44.0)).round();
    // Standalone adds a close button at the end (the frameless window has no title bar).
    let close_w = if crate::is_standalone() {
        DOCK_BTN
    } else {
        0.0
    };
    let inline_widths = [DOCK_BTN, badge_w, GAIN_KNOB_SIZE, seg_h, seg_h, close_w];
    let inline_gap = ((row_rect.width() - inline_widths.iter().sum::<f32>())
        / (inline_widths.len() + 1) as f32)
        .max(1.0);
    let mut inline_x = [0.0_f32; 6];
    let mut cursor = row_rect.left() + inline_gap;
    for (slot, w) in inline_x.iter_mut().zip(inline_widths) {
        *slot = cursor;
        cursor += w + inline_gap;
    }
    let (source_x, pair_gap) = if show_inline_logo {
        (inline_x[3], inline_gap)
    } else {
        (row_rect.left() + knob_w, gap)
    };

    if show_inline_logo {
        let badge_h = seg_h;
        let badge_x = inline_x[1];
        if close_w > 0.0 {
            let close_rect = egui::Rect::from_min_size(
                egui::pos2(inline_x[5], row_rect.center().y - DOCK_BTN * 0.5),
                egui::vec2(DOCK_BTN, DOCK_BTN),
            );
            if draw_close_button(ui, close_rect, "inline_close_btn") {
                crate::chrome::quit();
            }
        }
        let dock_rect = egui::Rect::from_min_size(
            egui::pos2(inline_x[0], row_rect.center().y - DOCK_BTN * 0.5),
            egui::vec2(DOCK_BTN, DOCK_BTN),
        );
        draw_dock_button(ui, dock_rect, "inline_dock_btn", ed);
        let badge_rect = egui::Rect::from_min_size(
            egui::pos2(badge_x, row_rect.top()),
            egui::vec2(badge_w, badge_h),
        );
        draw_logo_mark(ui, ui.painter(), badge_rect);
        let drag_resp = ui.interact(
            badge_rect,
            ui.id().with("inline_logo_drag"),
            egui::Sense::drag(),
        );
        if drag_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        if drag_resp.drag_started()
            || (drag_resp.contains_pointer() && ui.input(|i| i.pointer.primary_pressed()))
        {
            crate::chrome::begin_move();
        }
    }

    let sys_rect = egui::Rect::from_min_size(
        egui::pos2(source_x, row_rect.top()),
        egui::vec2(half, seg_h),
    );
    let mic_rect = egui::Rect::from_min_size(
        egui::pos2(source_x + half + pair_gap, row_rect.top()),
        egui::vec2(half, seg_h),
    );

    let sys_resp = ui.interact(sys_rect, ui.id().with("src_sys_row"), egui::Sense::click());
    let mic_resp = ui.interact(mic_rect, ui.id().with("src_mic_row"), egui::Sense::click());

    if sys_resp.hovered() || mic_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    if show_inline_logo {
        let gain_center = egui::pos2(inline_x[2] + GAIN_KNOB_RADIUS, row_rect.center().y);
        draw_playback_gain(ui, setter, params, gain_center, false);
    } else if with_knob {
        let gain_center = egui::pos2(row_rect.left() + GAIN_KNOB_RADIUS, row_rect.center().y);
        draw_playback_gain(ui, setter, params, gain_center, false);
    }

    let painter = ui.painter();
    for (rect, resp, source, label) in [
        (sys_rect, &sys_resp, AudioInputSource::SystemAudio, "System"),
        (mic_rect, &mic_resp, AudioInputSource::Microphone, "Mic"),
    ] {
        let active = ed.input_source == source;
        if !theme::is_monochrome() {
            // The same square silver LED buttons as the rest of the panel.
            let pressed = active || resp.is_pointer_button_down_on();
            let content = paint_hardware_button(painter, rect, pressed, true, resp.hovered());
            let colour = hardware_label_colour(pressed, true);
            if show_inline_logo {
                draw_compact_source_icon(painter, content, source, colour);
            } else {
                painter.text(
                    content,
                    egui::Align2::CENTER_CENTER,
                    label,
                    theme::font_small(),
                    colour,
                );
            }
        } else if active {
            let fill = if resp.hovered() {
                theme::accent_hover()
            } else {
                theme::accent()
            };
            painter.rect_filled(rect, egui::CornerRadius::same(theme::CONTROL_RADIUS), fill);
            if show_inline_logo {
                draw_compact_source_icon(painter, rect.center(), source, theme::bg());
            } else {
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    label,
                    theme::font_small(),
                    theme::bg(),
                );
            }
        } else {
            if resp.hovered() {
                painter.rect_filled(
                    rect,
                    egui::CornerRadius::same(theme::CONTROL_RADIUS),
                    theme::hover_fill(),
                );
            }
            let stroke_col = if resp.hovered() {
                theme::accent_hover()
            } else {
                theme::stroke()
            };
            let text_col = if resp.hovered() {
                theme::text()
            } else {
                theme::muted()
            };
            painter.rect_stroke(
                rect,
                egui::CornerRadius::same(theme::CONTROL_RADIUS),
                egui::Stroke::new(1.0_f32, stroke_col),
                egui::StrokeKind::Inside,
            );
            if show_inline_logo {
                draw_compact_source_icon(painter, rect.center(), source, text_col);
            } else {
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    label,
                    theme::font_small(),
                    text_col,
                );
            }
        }
    }
    if sys_resp.clicked() && ed.input_source != AudioInputSource::SystemAudio {
        ed.input_source = AudioInputSource::SystemAudio;
        ed.status = switch_input_source(&mut ed.active_links, AudioInputSource::SystemAudio);
    } else if mic_resp.clicked() && ed.input_source != AudioInputSource::Microphone {
        ed.input_source = AudioInputSource::Microphone;
        ed.status = switch_input_source(&mut ed.active_links, AudioInputSource::Microphone);
    }
}

/// Speaker / microphone glyph for the small square source buttons, drawn at half its design size
/// so it reads as a small legend rather than filling the button.
fn draw_compact_source_icon(
    painter: &egui::Painter,
    center: egui::Pos2,
    source: AudioInputSource,
    color: Color32,
) {
    const SCALE: f32 = 0.5;
    let p = |x: f32, y: f32| center + egui::vec2(x, y) * SCALE;
    let stroke = egui::Stroke::new(1.0_f32, color);
    match source {
        AudioInputSource::SystemAudio => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    p(-6.0, -3.0),
                    p(-3.0, -3.0),
                    p(1.0, -6.0),
                    p(1.0, 6.0),
                    p(-3.0, 3.0),
                    p(-6.0, 3.0),
                ],
                color,
                egui::Stroke::NONE,
            ));
            painter.line_segment([p(4.0, -3.0), p(6.0, 0.0)], stroke);
            painter.line_segment([p(6.0, 0.0), p(4.0, 3.0)], stroke);
        }
        AudioInputSource::Microphone => {
            painter.rect_stroke(
                egui::Rect::from_center_size(p(0.0, -2.0), egui::vec2(6.0, 9.0) * SCALE),
                egui::CornerRadius::same(1),
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.line_segment([p(-5.0, 0.0), p(-5.0, 3.0)], stroke);
            painter.line_segment([p(-5.0, 3.0), p(0.0, 5.0)], stroke);
            painter.line_segment([p(0.0, 5.0), p(5.0, 3.0)], stroke);
            painter.line_segment([p(5.0, 3.0), p(5.0, 0.0)], stroke);
            painter.line_segment([p(0.0, 5.0), p(0.0, 8.0)], stroke);
        }
    }
}

fn draw_buffer_section(
    ui: &mut egui::Ui,
    setter: &ParamSetter,
    params: &Arc<PirateSamplerParams>,
    width: f32,
) {
    let (sec_rect, _) = ui.allocate_exact_size(egui::vec2(width, H_BUFFER), egui::Sense::hover());
    let buffer_width = (width - BUFFER_GAIN_RESERVE).max(20.0);
    let label_rect = egui::Rect::from_min_size(sec_rect.min, egui::vec2(buffer_width, 14.0));
    let slider_rect = egui::Rect::from_min_size(
        egui::pos2(sec_rect.left(), sec_rect.top() + 16.0),
        egui::vec2(buffer_width, 18.0),
    );
    let gain_center = egui::pos2(
        sec_rect.right() - GAIN_KNOB_INSET,
        sec_rect.center().y + 3.0,
    );
    draw_playback_gain(ui, setter, params, gain_center, true);

    let mut secs = params.buffer_seconds.value();
    ui.painter().text(
        egui::pos2(label_rect.left(), label_rect.center().y),
        egui::Align2::LEFT_CENTER,
        "BUFFER",
        theme::font_tiny(),
        theme::muted(),
    );
    ui.painter().text(
        egui::pos2(label_rect.right(), label_rect.center().y),
        egui::Align2::RIGHT_CENTER,
        format!("{:.0} s", secs),
        theme::font_small(),
        theme::text(),
    );

    if draw_buffer_slider_in_rect(ui, slider_rect, &mut secs, 30.0, 600.0) {
        setter.begin_set_parameter(&params.buffer_seconds);
        setter.set_parameter(&params.buffer_seconds, secs);
        setter.end_set_parameter(&params.buffer_seconds);
    }
}

/// A machined silver cylinder knob seen from slightly above: a soft drop shadow, a darker side
/// wall showing below the top face (that is what gives it height), a top face shaded light to
/// dark with faint turned rings, a light rim highlight on the upper left, a very fine outline,
/// and a black pointer line. `norm` is the 0..=1 position across the 270 degree sweep.
///
/// Every colour is opaque: this renderer blends translucent white far too strongly, so
/// highlights are computed colours rather than alpha overlays.
fn draw_silver_knob(painter: &egui::Painter, center: egui::Pos2, norm: f32) {
    let r = GAIN_KNOB_RADIUS * 0.68;
    let wall = (r * 0.16).max(1.5);
    let angle = std::f32::consts::PI * (0.75 + norm * 1.5);
    let dir = egui::vec2(angle.cos(), angle.sin());
    let outline = egui::Stroke::new(0.6_f32, Color32::from_rgb(70, 74, 82));

    // Shadow cast down and to the right.
    painter.circle_filled(
        center + egui::vec2(0.8, wall + 1.2),
        r + 0.6,
        Color32::from_black_alpha(70),
    );

    // Side wall: the same disc dropped by the wall height, in darker silver.
    let side = center + egui::vec2(0.0, wall);
    gradient_disc(
        painter,
        side,
        r,
        Color32::from_rgb(150, 154, 162),
        Color32::from_rgb(92, 96, 104),
    );
    painter.circle_stroke(side, r, outline);

    // Top face, lit from above.
    gradient_disc(
        painter,
        center,
        r,
        Color32::from_rgb(242, 243, 246),
        Color32::from_rgb(168, 172, 180),
    );
    // Faint turned rings, alternating a touch lighter and darker than the face around them.
    for (i, frac) in [0.78_f32, 0.56, 0.34].into_iter().enumerate() {
        let ring = if i % 2 == 0 {
            Color32::from_rgb(196, 199, 205)
        } else {
            Color32::from_rgb(226, 228, 232)
        };
        painter.circle_stroke(center, r * frac, egui::Stroke::new(0.5_f32, ring));
    }
    // Rim highlight along the upper-left edge.
    let arc: Vec<egui::Pos2> = (0..=16)
        .map(|i| {
            let a = (200.0_f32 + i as f32 * 7.5).to_radians();
            center + egui::vec2(a.cos(), a.sin()) * (r - 0.8)
        })
        .collect();
    painter.add(egui::Shape::line(
        arc,
        egui::Stroke::new(0.9_f32, Color32::from_rgb(252, 252, 253)),
    ));
    painter.circle_stroke(center, r, outline);

    // Black pointer line across the top face.
    painter.line_segment(
        [center + dir * (r * 0.2), center + dir * (r - 1.6)],
        egui::Stroke::new(1.6_f32, Color32::from_rgb(16, 16, 18)),
    );
}

/// A filled disc shaded from `top` (upper edge) to `bottom` (lower edge).
fn gradient_disc(
    painter: &egui::Painter,
    center: egui::Pos2,
    radius: f32,
    top: Color32,
    bottom: Color32,
) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(center, top.lerp_to_gamma(bottom, 0.5));
    const SEGMENTS: u32 = 48;
    for i in 0..=SEGMENTS {
        let a = i as f32 / SEGMENTS as f32 * std::f32::consts::TAU;
        let offset = egui::vec2(a.cos(), a.sin()) * radius;
        let t = (offset.y / radius + 1.0) * 0.5;
        mesh.colored_vertex(center + offset, top.lerp_to_gamma(bottom, t));
        if i > 0 {
            mesh.add_triangle(0, i, i + 1);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

fn draw_playback_gain(
    ui: &mut egui::Ui,
    setter: &ParamSetter,
    params: &Arc<PirateSamplerParams>,
    center: egui::Pos2,
    show_label: bool,
) {
    let rect = egui::Rect::from_center_size(center, egui::vec2(GAIN_KNOB_SIZE, GAIN_KNOB_SIZE));
    // The inline and buffer layouts never share a frame, but distinct IDs keep drag state from
    // leaking between them if that ever changes.
    let response = ui.interact(
        rect,
        ui.id().with(("playback_gain", show_label)),
        egui::Sense::click_and_drag(),
    );
    let gain = params.playback_gain_db.value();
    let drag_id = response.id.with("start_gain");
    if response.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().data_mut(|data| data.insert_temp(drag_id, gain));
        setter.begin_set_parameter(&params.playback_gain_db);
    }
    if response.dragged_by(egui::PointerButton::Primary) {
        let start_gain = ui.ctx().data(|data| data.get_temp::<f32>(drag_id));
        let origin = ui.input(|input| input.pointer.press_origin());
        if let (Some(start_gain), Some(origin), Some(position)) =
            (start_gain, origin, response.interact_pointer_pos())
        {
            let value = playback_gain_from_drag(start_gain, position.y - origin.y);
            setter.set_parameter(&params.playback_gain_db, value);
        }
    }
    if response.drag_stopped_by(egui::PointerButton::Primary) {
        setter.end_set_parameter(&params.playback_gain_db);
        ui.ctx().data_mut(|data| data.remove::<f32>(drag_id));
    }
    if response.double_clicked_by(egui::PointerButton::Primary) {
        setter.begin_set_parameter(&params.playback_gain_db);
        setter.set_parameter(&params.playback_gain_db, 0.0);
        setter.end_set_parameter(&params.playback_gain_db);
    }
    let painter = ui.painter();
    // Silkscreened 70s dial tick marks around the potentiometer skirt.
    for tick_idx in 0..=10 {
        let frac = tick_idx as f32 / 10.0;
        let angle = (-135.0_f32 + frac * 270.0).to_radians() - std::f32::consts::FRAC_PI_2;
        let is_major = tick_idx == 0 || tick_idx == 5 || tick_idx == 10;
        let r0 = GAIN_KNOB_RADIUS - 1.0;
        let r1 = GAIN_KNOB_RADIUS + if is_major { 3.5 } else { 2.0 };
        let dir = egui::vec2(angle.cos(), angle.sin());
        painter.line_segment(
            [center + dir * r0, center + dir * r1],
            egui::Stroke::new(
                if is_major { 1.3_f32 } else { 1.0_f32 },
                if is_major {
                    theme::text()
                } else {
                    theme::muted()
                },
            ),
        );
    }
    let norm = ((gain - PLAYBACK_GAIN_MIN_DB) / (PLAYBACK_GAIN_MAX_DB - PLAYBACK_GAIN_MIN_DB))
        .clamp(0.0, 1.0);
    if theme::is_monochrome() {
        // Flat monochrome dial with a white pointer.
        let radius = GAIN_KNOB_RADIUS * 0.62;
        painter.circle_filled(center, radius, theme::track_fill());
        painter.circle_stroke(center, radius, egui::Stroke::new(1.0_f32, theme::stroke()));
        let angle = std::f32::consts::PI * (0.75 + norm * 1.5);
        let tip = center + egui::vec2(angle.cos(), angle.sin()) * (radius - 3.0);
        painter.line_segment([center, tip], egui::Stroke::new(2.0_f32, theme::accent()));
    } else {
        draw_silver_knob(painter, center, norm);
    }
}

fn playback_gain_from_drag(start_gain: f32, vertical_distance: f32) -> f32 {
    (start_gain - vertical_distance * 0.5).clamp(PLAYBACK_GAIN_MIN_DB, PLAYBACK_GAIN_MAX_DB)
}

fn draw_buffer_slider_in_rect(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    secs: &mut f32,
    min_s: f32,
    max_s: f32,
) -> bool {
    let handle_r = 6.0;
    let resp = ui.interact(
        rect,
        ui.id().with("monochrome_buf_slider"),
        egui::Sense::click_and_drag(),
    );
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let rail_left = rect.left() + handle_r + 1.0;
    let rail_right = rect.right() - handle_r - 1.0;
    let rail_w = (rail_right - rail_left).max(1.0);

    let mut changed = false;
    if resp.clicked() || resp.dragged() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let t = ((pos.x - rail_left) / rail_w).clamp(0.0, 1.0);
            let next = (min_s + t * (max_s - min_s)).round().clamp(min_s, max_s);
            if (next - *secs).abs() >= 0.5 {
                *secs = next;
                changed = true;
            }
        }
    }

    let norm = ((*secs - min_s) / (max_s - min_s)).clamp(0.0, 1.0);
    let handle_x = rail_left + norm * rail_w;
    let cy = rect.center().y;
    let track_h = 4.0;

    let painter = ui.painter();

    let track_rect = egui::Rect::from_min_max(
        egui::pos2(rail_left, cy - track_h * 0.5),
        egui::pos2(rail_right, cy + track_h * 0.5),
    );
    painter.rect_filled(track_rect, egui::CornerRadius::same(2), theme::track_fill());

    let active_rect = egui::Rect::from_min_max(
        egui::pos2(rail_left, cy - track_h * 0.5),
        egui::pos2(handle_x.max(rail_left + 1.5), cy + track_h * 0.5),
    );
    painter.rect_filled(active_rect, egui::CornerRadius::same(2), theme::accent());

    let handle_rect =
        egui::Rect::from_center_size(egui::pos2(handle_x, cy), egui::vec2(14.0, 16.0));
    if theme::is_monochrome() {
        let fill = if resp.hovered() || resp.dragged() {
            theme::accent_hover()
        } else {
            theme::accent()
        };
        painter.rect_filled(handle_rect, egui::CornerRadius::ZERO, fill);
        painter.rect_stroke(
            handle_rect,
            egui::CornerRadius::ZERO,
            egui::Stroke::new(1.0_f32, theme::bg()),
            egui::StrokeKind::Inside,
        );
    } else {
        let fader = hardware_texture(
            ui,
            "teragon_fader",
            include_bytes!("../../../assets/teragon/fader.png"),
            egui::TextureOptions::LINEAR,
        );
        painter.image(
            fader.id(),
            handle_rect,
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }

    changed
}

fn draw_transport_group(
    ui: &mut egui::Ui,
    egui_ctx: &egui::Context,
    setter: &ParamSetter,
    params: &Arc<PirateSamplerParams>,
    ed: &mut EditorState,
    width: f32,
) {
    let btn_h = 24.0;
    let gap = 4.0;
    let (group_rect, _) =
        ui.allocate_exact_size(egui::vec2(width, H_TRANSPORT), egui::Sense::hover());

    let paused = params.pause.value();
    let pause_label = if paused { "Resume" } else { "Pause" };

    let r0 = egui::Rect::from_min_size(group_rect.min, egui::vec2(width, btn_h));
    let r1 = egui::Rect::from_min_size(
        egui::pos2(group_rect.left(), r0.bottom() + gap),
        egui::vec2(width, btn_h),
    );
    let r2 = egui::Rect::from_min_size(
        egui::pos2(group_rect.left(), r1.bottom() + gap),
        egui::vec2(width, btn_h),
    );
    let r3 = egui::Rect::from_min_size(
        egui::pos2(group_rect.left(), r2.bottom() + gap),
        egui::vec2(width, btn_h),
    );

    if draw_transport_button_in_rect(ui, r0, "tr_pause", pause_label, true, paused) {
        setter.begin_set_parameter(&params.pause);
        setter.set_parameter(&params.pause, !paused);
        setter.end_set_parameter(&params.pause);
    }

    if draw_transport_button_in_rect(ui, r1, "tr_freeze", "Freeze (H)", true, ed.freeze_view) {
        ed.freeze_view = !ed.freeze_view;
        if !ed.freeze_view {
            ed.frozen_peaks = None;
        }
    }

    // Settings button (replaced old Drag -> Bitwig button)
    draw_inline_settings_button(ui, r2, egui_ctx, ed);

    if draw_transport_button_in_rect(ui, r3, "tr_clips", "Clips", true, false) {
        ed.status = open_clips_folder();
    }
}

fn draw_inline_settings_button(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    egui_ctx: &egui::Context,
    ed: &mut EditorState,
) {
    let id = ui.id().with("tr_settings_btn");
    let resp = ui.interact(rect, id, egui::Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let popup_id = id.with("popup");
    if resp.clicked() {
        ui.memory_mut(|mem| mem.toggle_popup(popup_id));
    }

    let is_open = ui.memory(|mem| mem.is_popup_open(popup_id));
    let painter = ui.painter();
    let fill = if is_open || resp.hovered() {
        theme::hover_fill()
    } else {
        theme::panel()
    };
    let stroke_col = if is_open || resp.hovered() {
        theme::accent_hover()
    } else {
        theme::stroke()
    };
    painter.rect_filled(rect, egui::CornerRadius::same(theme::CONTROL_RADIUS), fill);
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(theme::CONTROL_RADIUS),
        egui::Stroke::new(1.0_f32, stroke_col),
        egui::StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "Settings",
        theme::font_small(),
        theme::text(),
    );

    let cx = rect.right() - 12.0;
    let cy = rect.center().y + 0.5;
    let chev_stroke = egui::Stroke::new(1.2_f32, theme::text());
    painter.line_segment(
        [egui::pos2(cx - 3.0, cy - 1.5), egui::pos2(cx, cy + 1.5)],
        chev_stroke,
    );
    painter.line_segment(
        [egui::pos2(cx, cy + 1.5), egui::pos2(cx + 3.0, cy - 1.5)],
        chev_stroke,
    );

    egui::popup::popup_below_widget(
        ui,
        popup_id,
        &resp,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            let item_w = 156.0_f32;
            ui.set_min_width(item_w);
            ui.set_max_width(item_w);
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 5.0);
            let btn_h = 24.0;

            let aot_label = if ed.always_on_top {
                "Always on Top: ON"
            } else {
                "Always on Top: OFF"
            };
            let (r_aot, _) =
                ui.allocate_exact_size(egui::vec2(item_w, btn_h), egui::Sense::hover());
            if draw_transport_button_in_rect(
                ui,
                r_aot,
                "inline_aot",
                aot_label,
                true,
                ed.always_on_top,
            ) {
                ed.always_on_top = !ed.always_on_top;
                crate::chrome::set_always_on_top(ed.always_on_top);
                ed.status = if ed.always_on_top {
                    "Always on Top: ON".to_string()
                } else {
                    "Always on Top: OFF".to_string()
                };
            }

            let has_sel = ed.selection.is_some();
            let (r_cp, _) = ui.allocate_exact_size(egui::vec2(item_w, btn_h), egui::Sense::hover());
            if draw_transport_button_in_rect(
                ui,
                r_cp,
                "inline_copy",
                "Copy Selection",
                has_sel,
                false,
            ) {
                ed.status = copy_selection_to_clipboard(ed, egui_ctx);
                ui.memory_mut(|mem| mem.close_popup());
            }
        },
    );
}

fn draw_transport_button_in_rect(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id_salt: &str,
    label: &str,
    enabled: bool,
    engaged: bool,
) -> bool {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let resp = ui.interact(rect, ui.id().with(id_salt), sense);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let painter = ui.painter();
    if theme::is_monochrome() {
        // Flat monochrome controls, as in the original theme.
        if engaged {
            let fill = if resp.hovered() {
                theme::accent_hover()
            } else {
                theme::accent()
            };
            painter.rect_filled(rect, egui::CornerRadius::same(theme::CONTROL_RADIUS), fill);
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                label,
                theme::font_small(),
                theme::bg(),
            );
        } else {
            let fill = if !enabled || resp.hovered() {
                theme::hover_fill()
            } else {
                theme::panel()
            };
            let stroke_col = if !enabled {
                theme::disabled_stroke()
            } else if resp.hovered() {
                theme::accent_hover()
            } else {
                theme::stroke()
            };
            let text_col = if !enabled {
                theme::disabled_text()
            } else {
                theme::text()
            };
            painter.rect_filled(rect, egui::CornerRadius::same(theme::CONTROL_RADIUS), fill);
            painter.rect_stroke(
                rect,
                egui::CornerRadius::same(theme::CONTROL_RADIUS),
                egui::Stroke::new(1.0_f32, stroke_col),
                egui::StrokeKind::Inside,
            );
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                label,
                theme::font_small(),
                text_col,
            );
        }
        return enabled && resp.clicked();
    }
    let pressed = enabled && (engaged || resp.is_pointer_button_down_on());
    let content = paint_hardware_button(painter, rect, pressed, enabled, resp.hovered());
    painter.text(
        content,
        egui::Align2::CENTER_CENTER,
        label,
        theme::font_small(),
        hardware_label_colour(pressed, enabled),
    );

    enabled && resp.clicked()
}

/// Red of the buttons' LED when lit, its pale hot centre, and the unlit lens.
const LED_ON: Color32 = Color32::from_rgb(255, 68, 56);
const LED_HOT: Color32 = Color32::from_rgb(255, 210, 196);
const LED_OFF: Color32 = Color32::from_rgb(64, 24, 24);

/// Legend colour on a silver hardware button: dark engraving, darkest when engaged, faded
/// when disabled.
fn hardware_label_colour(pressed: bool, enabled: bool) -> Color32 {
    if !enabled {
        Color32::from_rgb(0x8A, 0x90, 0x9A)
    } else if pressed {
        Color32::from_rgb(0x0E, 0x10, 0x14)
    } else {
        Color32::from_rgb(0x26, 0x2A, 0x31)
    }
}

/// Horizontal brushed-metal grain: a few short strokes per pixel row, each a few levels lighter or
/// darker than the face beneath it (`top`..`bottom` is the face gradient). Strokes are opaque
/// colours computed from the face rather than alpha overlays, because translucent white is
/// blended far too strongly by this renderer. The pattern is a fixed hash of the row and button
/// size, so it is stable from frame to frame (no shimmer) while still looking irregular.
fn paint_brush_grain(painter: &egui::Painter, rect: egui::Rect, top: Color32, bottom: Color32) {
    let rows = rect.height().floor() as u32;
    let seed = (rect.width() as u32).wrapping_mul(0x9E37_79B9);
    let hash = |n: u32| {
        n.wrapping_add(seed)
            .wrapping_mul(0x85EB_CA6B)
            .rotate_left(13)
            .wrapping_mul(0xC2B2_AE35)
            ^ (n >> 7)
    };
    let nudge = |c: Color32, delta: i16| {
        let adj = |v: u8| (v as i16 + delta).clamp(0, 255) as u8;
        Color32::from_rgb(adj(c.r()), adj(c.g()), adj(c.b()))
    };
    for row in 0..rows {
        let t = (row as f32 + 0.5) / rect.height().max(1.0);
        let face = top.lerp_to_gamma(bottom, t);
        let y = rect.top() + row as f32 + 0.5;
        for stroke in 0..3u32 {
            let h = hash(row * 3 + stroke);
            let start = (h & 0xFF) as f32 / 255.0;
            let len = 0.12 + ((h >> 8) & 0xFF) as f32 / 255.0 * 0.35;
            let end = (start + len).min(1.0);
            let strength = 2 + ((h >> 16) & 0x07) as i16; // 2..=9 levels
            let delta = if h & 0x0100_0000 != 0 {
                strength
            } else {
                -strength
            };
            painter.line_segment(
                [
                    egui::pos2(rect.left() + rect.width() * start, y),
                    egui::pos2(rect.left() + rect.width() * end, y),
                ],
                egui::Stroke::new(1.0_f32, nudge(face, delta)),
            );
        }
    }
}

/// A square-edged tactile button: a brushed-silver face shaded top to bottom with fine grain, bevelled
/// edges and a drop shadow (all reversed or gone when pushed in), a black outline, and an LED that lights while the button is
/// engaged. Wide buttons carry the LED as a bar on the right; small square ones as a short bar
/// along the bottom. Returns where the legend or icon should be centred.
fn paint_hardware_button(
    painter: &egui::Painter,
    rect: egui::Rect,
    pressed: bool,
    enabled: bool,
    hovered: bool,
) -> egui::Pos2 {
    let lift = if hovered && enabled { 10 } else { 0 };
    let shade = |(r, g, b): (u8, u8, u8)| {
        Color32::from_rgb(
            r.saturating_add(lift),
            g.saturating_add(lift),
            b.saturating_add(lift),
        )
    };
    // Raised: lit from above, so the face runs light to dark. Pushed in: the face is concave,
    // so the shading flips, dark at the top.
    // Kept gentle so the face reads as satin brushed metal rather than polished chrome.
    let (top, bottom) = if pressed {
        (shade((158, 162, 169)), shade((186, 189, 195)))
    } else {
        (shade((204, 207, 212)), shade((166, 170, 177)))
    };

    // Drop shadow under a raised button; a pushed-in one sits flush.
    if !pressed {
        painter.rect_filled(
            rect.translate(egui::vec2(1.0, 1.5)),
            egui::CornerRadius::ZERO,
            Color32::from_black_alpha(90),
        );
    }

    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
    paint_brush_grain(painter, rect.shrink(1.0), top, bottom);

    // Bevel: highlight on the top and left edges and shadow on the bottom and right when raised;
    // reversed when pushed in.
    let inner = rect.shrink(1.0);
    let (light, light_side, dark, dark_side) = (
        Color32::from_rgb(255, 255, 255),
        Color32::from_rgb(244, 245, 248),
        Color32::from_rgb(92, 96, 104),
        Color32::from_rgb(112, 116, 124),
    );
    let (top_c, left_c, bottom_c, right_c) = if pressed {
        (
            Color32::from_rgb(84, 88, 96),
            Color32::from_rgb(104, 108, 116),
            Color32::from_rgb(222, 224, 228),
            Color32::from_rgb(210, 213, 218),
        )
    } else {
        (light, light_side, dark, dark_side)
    };
    let edge = |a: egui::Pos2, b: egui::Pos2, c: Color32| {
        painter.line_segment([a, b], egui::Stroke::new(1.0_f32, c));
    };
    edge(
        egui::pos2(inner.left(), inner.top() + 0.5),
        egui::pos2(inner.right(), inner.top() + 0.5),
        top_c,
    );
    edge(
        egui::pos2(inner.left() + 0.5, inner.top()),
        egui::pos2(inner.left() + 0.5, inner.bottom()),
        left_c,
    );
    edge(
        egui::pos2(inner.left(), inner.bottom() - 0.5),
        egui::pos2(inner.right(), inner.bottom() - 0.5),
        bottom_c,
    );
    edge(
        egui::pos2(inner.right() - 0.5, inner.top()),
        egui::pos2(inner.right() - 0.5, inner.bottom()),
        right_c,
    );
    painter.rect_stroke(
        rect,
        egui::CornerRadius::ZERO,
        egui::Stroke::new(1.0_f32, Color32::from_rgb(52, 56, 64)),
        egui::StrokeKind::Inside,
    );

    let lit = pressed && enabled;
    let wide = rect.width() >= 56.0;
    let led = if wide {
        let w = (rect.width() * 0.1).clamp(8.0, 16.0);
        egui::Rect::from_center_size(
            egui::pos2(rect.right() - 7.0 - w * 0.5, rect.center().y),
            egui::vec2(w, 3.0),
        )
    } else {
        egui::Rect::from_center_size(
            egui::pos2(rect.center().x, rect.bottom() - 3.5),
            egui::vec2((rect.width() * 0.4).max(6.0), 2.0),
        )
    };
    if lit {
        painter.rect_filled(
            led.expand(1.5),
            egui::CornerRadius::ZERO,
            LED_ON.gamma_multiply(0.25),
        );
        painter.rect_filled(led, egui::CornerRadius::ZERO, LED_ON);
        painter.rect_filled(
            led.shrink2(egui::vec2(led.width() * 0.2, led.height() * 0.3)),
            egui::CornerRadius::ZERO,
            LED_HOT,
        );
    } else {
        painter.rect_filled(led, egui::CornerRadius::ZERO, LED_OFF);
    }
    painter.rect_stroke(
        led,
        egui::CornerRadius::ZERO,
        egui::Stroke::new(0.6_f32, Color32::from_rgb(10, 10, 12)),
        egui::StrokeKind::Outside,
    );

    let push = if pressed { 1.0 } else { 0.0 };
    if wide {
        // Centre the legend in the face left of the LED.
        egui::pos2((rect.left() + led.left()) * 0.5, rect.center().y + push)
    } else {
        egui::pos2(rect.center().x, rect.center().y - 1.5 + push)
    }
}

fn draw_export_button(ui: &mut egui::Ui, width: f32, height: f32, enabled: bool) -> bool {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    draw_transport_button_in_rect(ui, rect, "export_wav_btn", "Export WAV", enabled, enabled)
}

fn draw_meter_section(ui: &mut egui::Ui, width: f32, db: f32, cur_norm: f32, peak_hold_norm: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, H_METER), egui::Sense::hover());
    let painter = ui.painter();

    let db_str = if db > -55.0 {
        format!("{:+.1} dB", db)
    } else {
        "-inf dB".to_string()
    };
    let db_col = if db > -55.0 {
        theme::text()
    } else {
        theme::muted()
    };

    let row = egui::Rect::from_min_size(rect.min, egui::vec2(width, 14.0));
    painter.text(
        egui::pos2(row.left(), row.center().y),
        egui::Align2::LEFT_CENTER,
        "dB",
        theme::font_tiny(),
        theme::muted(),
    );
    painter.text(
        egui::pos2(row.right(), row.center().y),
        egui::Align2::RIGHT_CENTER,
        db_str,
        theme::font_tiny(),
        db_col,
    );

    let bar_rect = egui::Rect::from_min_max(
        egui::pos2(row.left() + 20.0, row.center().y - 3.0),
        egui::pos2(row.right() - 56.0, row.center().y + 3.0),
    );

    painter.rect_filled(bar_rect, egui::CornerRadius::ZERO, theme::track_fill());
    if cur_norm > 0.01 {
        let fill_w = (bar_rect.width() * cur_norm).clamp(2.0, bar_rect.width());
        let fill_rect =
            egui::Rect::from_min_size(bar_rect.min, egui::vec2(fill_w, bar_rect.height()));
        painter.rect_filled(fill_rect, egui::CornerRadius::ZERO, theme::text());
    }

    if peak_hold_norm > 0.02 {
        let tick_w = 3.0;
        let tick_x = (bar_rect.left() + bar_rect.width() * peak_hold_norm - tick_w)
            .clamp(bar_rect.left(), bar_rect.right() - tick_w);
        let tick_rect = egui::Rect::from_min_size(
            egui::pos2(tick_x, bar_rect.top()),
            egui::vec2(tick_w, bar_rect.height()),
        );
        painter.rect_filled(tick_rect, egui::CornerRadius::ZERO, theme::text());
    }
}

fn draw_single_line_status(ui: &mut egui::Ui, width: f32, status: &str) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, H_STATUS_LINE), egui::Sense::hover());
    let truncated = truncate_status_to_width(ui.painter(), status, width, theme::font_tiny());
    ui.painter().text(
        egui::pos2(rect.left(), rect.center().y),
        egui::Align2::LEFT_CENTER,
        truncated,
        theme::font_tiny(),
        theme::muted(),
    );
}

fn truncate_status_to_width(
    painter: &egui::Painter,
    text: &str,
    max_w: f32,
    font: egui::FontId,
) -> String {
    let single_line = text.lines().next().unwrap_or("");
    let full_galley = painter.layout_no_wrap(single_line.to_string(), font.clone(), theme::muted());
    if full_galley.size().x <= max_w {
        return single_line.to_string();
    }
    let chars: Vec<char> = single_line.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let candidate: String = chars[..mid].iter().collect::<String>() + "...";
        let g = painter.layout_no_wrap(candidate, font.clone(), theme::muted());
        if g.size().x <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    chars[..lo].iter().collect::<String>() + "..."
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use parking_lot::Mutex;
    use pirate_sampler_dsp::RingBuffer;

    use super::*;

    #[test]
    fn gain_drag_does_not_start_panel_move() {
        let ctx = egui::Context::default();
        let knob = egui::Rect::from_min_size(
            egui::pos2(30.0, 30.0),
            egui::vec2(GAIN_KNOB_SIZE, GAIN_KNOB_SIZE),
        );
        let start = knob.center();
        let mut move_started = false;
        let mut knob_dragged = false;
        for events in [
            vec![egui::Event::PointerMoved(start)],
            vec![egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            }],
            vec![egui::Event::PointerMoved(start + egui::vec2(0.0, -15.0))],
        ] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(200.0, 200.0),
                )),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let bg = ui.interact(
                        ui.max_rect(),
                        ui.id().with("panel_bg_drag"),
                        egui::Sense::drag(),
                    );
                    move_started |= panel_background_starts_move(&bg);
                    let response = ui.interact(
                        knob,
                        ui.id().with(("playback_gain", true)),
                        egui::Sense::click_and_drag(),
                    );
                    knob_dragged |= response.dragged_by(egui::PointerButton::Primary);
                });
            });
        }
        assert!(!move_started, "knob press must not start window movement");
        assert!(knob_dragged, "primary drag must reach the gain knob");
    }

    #[test]
    fn playback_gain_drag_uses_total_vertical_distance() {
        assert_eq!(playback_gain_from_drag(0.0, -10.0), 5.0);
        assert_eq!(playback_gain_from_drag(0.0, 10.0), -5.0);
        assert_eq!(playback_gain_from_drag(0.0, -30.0), 15.0);
        assert_eq!(playback_gain_from_drag(0.0, -100.0), 24.0);
        assert_eq!(playback_gain_from_drag(0.0, 200.0), -60.0);
        assert_eq!(playback_gain_from_drag(0.0, 0.5), -0.25);
    }

    /// Editor whose ring is exactly full with `frames` frames valued by their logical index, so
    /// normalized timeline positions map straight onto them.
    fn editor_with_frames(frames: usize) -> EditorState {
        let ring = RingBuffer::with_capacity(48_000.0, frames.max(1));
        let ed = EditorState::new(Arc::new(Mutex::new(ring)));
        {
            let mut ring = ed.ring.lock();
            for i in 0..frames {
                ring.write_frame(i as f32, -(i as f32));
            }
        }
        ed
    }

    #[test]
    fn transport_toggles_play_and_pause() {
        let mut ed = editor_with_frames(8);
        assert_eq!(toggle_playback(&mut ed), "Playing");
        assert!(ed.ring.lock().is_playing());
        assert_eq!(toggle_playback(&mut ed), "Paused");
        assert!(!ed.ring.lock().is_playing());
    }

    #[test]
    fn pausing_a_scrubbed_loop_keeps_the_rotation_and_releases_the_audio_lock() {
        let mut ed = editor_with_frames(8);
        ed.selection = Some((0.25, 0.5));
        assert_eq!(toggle_playback(&mut ed), "Playing");
        assert_eq!(ed.ring.lock().shift_content(-2), -2);

        assert_eq!(toggle_playback(&mut ed), "Paused");

        let ring = ed.ring.lock();
        assert_eq!(ring.shift_frames(), 0, "the scrub must be baked in");
        assert_eq!(ring.read_logical(2), Some((4.0, -4.0)));
        assert_eq!(ring.read_logical(0), Some((2.0, -2.0)));
        assert_eq!(
            ring.filled_frames(),
            8,
            "the bake must preserve the capture"
        );
        drop(ring);
        assert!(ed.spare_ring.is_some(), "the parking ring is retained");
    }

    #[test]
    fn transport_loops_only_the_selection() {
        let mut ed = editor_with_frames(8);
        ed.selection = Some((0.5, 0.75));
        assert_eq!(toggle_playback(&mut ed), "Playing");
        assert_eq!(ed.ring.lock().next_playback_frame(), Some((4.0, -4.0)));
        assert_eq!(ed.ring.lock().next_playback_frame(), Some((5.0, -5.0)));
        assert_eq!(
            ed.ring.lock().next_playback_frame(),
            Some((4.0, -4.0)),
            "playback must loop to the selection start"
        );
    }

    #[test]
    fn transport_resumes_from_the_parked_playhead() {
        let mut ed = editor_with_frames(8);
        ed.selection = Some((0.5, 1.0));
        assert_eq!(toggle_playback(&mut ed), "Playing");
        assert_eq!(ed.ring.lock().next_playback_frame(), Some((4.0, -4.0)));
        assert_eq!(toggle_playback(&mut ed), "Paused");
        assert_eq!(toggle_playback(&mut ed), "Playing");
        assert_eq!(ed.ring.lock().next_playback_frame(), Some((5.0, -5.0)));
        assert_eq!(ed.ring.lock().next_playback_frame(), Some((6.0, -6.0)));
        assert_eq!(ed.ring.lock().next_playback_frame(), Some((7.0, -7.0)));
        assert_eq!(ed.ring.lock().next_playback_frame(), Some((4.0, -4.0)));
    }

    #[test]
    fn transport_without_audio_reports_nothing_to_play() {
        let mut ed = editor_with_frames(0);
        assert_eq!(toggle_playback(&mut ed), "Nothing recorded yet.");
        assert!(!ed.ring.lock().is_playing());
    }
}
