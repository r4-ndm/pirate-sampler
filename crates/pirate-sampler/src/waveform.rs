//! Waveform plot rendering, region selection hit-testing, edge resizing,
//! and direct drag-to-DAW interaction.

use nih_plug_egui::egui::{self, Color32};
use parking_lot::{Mutex, MutexGuard};
use pirate_sampler_dsp::RingBuffer;

use crate::clips::drag_out_selection;
use crate::editor::{pause_playback_off_lock, toggle_playback, EditorState, LoopSlide};
use crate::theme;

const EDGE_GRAB_PX: f32 = 8.0;
/// Right-button travel below this is a click (toggle playback) rather than a pan drag.
const SEC_CLICK_SLOP_PX: f32 = 4.0;
/// Thickness of the metal bezel around the waveform glass, in points. Kept as thin as the
/// artwork allows so the plot reads full-bleed.
const BEZEL_EDGE: f32 = 6.0;
/// UV inset of the 9-slice border. The artwork's border is 64/384 of its width; taking the outer
/// 48 px keeps each corner screw inside its corner cell, so the thin frame shows one small screw
/// per corner instead of smearing them along the edges.
const BEZEL_UV_INSET: f32 = 48.0 / 384.0;

/// Pixel x for a normalized buffer position inside the visible `view` window.
fn x_at_t(t: f32, plot_rect: egui::Rect, view: (f32, f32)) -> f32 {
    let span = (view.1 - view.0).max(f32::EPSILON);
    plot_rect.left() + ((t - view.0) / span) * plot_rect.width()
}

/// Normalized buffer position for a pixel x inside the visible `view` window.
fn t_at_x(x: f32, plot_rect: egui::Rect, view: (f32, f32)) -> f32 {
    let span = (view.1 - view.0).max(f32::EPSILON);
    view.0 + ((x - plot_rect.left()) / plot_rect.width()) * span
}

#[allow(clippy::too_many_arguments)]
pub fn draw_waveform_card(
    ui: &mut egui::Ui,
    ed: &mut EditorState,
    card_h: f32,
    is_empty: bool,
    _paused: bool,
) {
    let (plot_rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), card_h),
        egui::Sense::click_and_drag(),
    );
    let painter = ui.painter_at(plot_rect);

    painter.rect_filled(plot_rect, egui::CornerRadius::ZERO, theme::plot_bg());
    if !theme::is_monochrome() {
        draw_bezel(ui, &painter, plot_rect);
    }

    let mid = plot_rect.center().y;

    // The monochrome renderer keeps the original one-bucket-per-pixel density; the LED
    // columns need wider buckets so their segments stay distinct.
    let num_buckets = if theme::is_monochrome() {
        (plot_rect.width().max(32.0) as usize).clamp(32, 2048)
    } else {
        ((plot_rect.width() / 7.0) as usize).clamp(1, 512)
    };
    let (view_start, view_end) = ed.view_range;
    let visible_start = view_start.max(0.0);
    let visible_end = view_end.min(1.0);
    let visible_fraction = ((visible_end - visible_start) / (view_end - view_start)).max(0.0);
    let visible_buckets = ((num_buckets as f32 * visible_fraction).ceil() as usize).max(1);
    let (peaks, playhead) =
        waveform_snapshot(ed, num_buckets, visible_buckets, visible_start, visible_end);

    // The monochrome waveform fills the card; the bezelled one clips to the glass.
    let peaks_clip = if theme::is_monochrome() {
        plot_rect
    } else {
        plot_rect.shrink(BEZEL_EDGE)
    };
    let peaks_painter = painter.with_clip_rect(peaks_clip);
    draw_peaks(&peaks_painter, plot_rect, ed.view_range, &peaks, is_empty);

    let hovering_edge = handle_pointer_interaction(ui, &response, plot_rect, ed);

    if let Some((a, b)) = ed.selection {
        draw_selection_overlay(&painter, plot_rect, mid, a, b, hovering_edge, ed.view_range);
    }

    draw_playhead(&painter, plot_rect, ed.view_range, playhead);

    if ed.drop_hover {
        draw_drop_hover(&painter, plot_rect);
    }

    if ed.freeze_view {
        draw_state_stamp(&painter, plot_rect, "FROZEN");
    }
}

/// Full-plot highlight shown while an audio file is dragged over the window.
fn draw_drop_hover(painter: &egui::Painter, plot_rect: egui::Rect) {
    let glass = plot_rect.shrink(BEZEL_EDGE);
    painter.rect_filled(
        glass,
        egui::CornerRadius::ZERO,
        Color32::from_black_alpha(170),
    );
    painter.rect_stroke(
        glass,
        egui::CornerRadius::ZERO,
        egui::Stroke::new(2.0_f32, theme::accent_hover()),
        egui::StrokeKind::Inside,
    );
    let font = if plot_rect.height() < 60.0 {
        theme::font_small()
    } else {
        theme::font_body()
    };
    painter.text(
        plot_rect.center(),
        egui::Align2::CENTER_CENTER,
        "DROP TO LOAD",
        font,
        theme::accent_hover(),
    );
}

/// Scale the bezel's edges independently so its corners retain their proportions.
fn draw_bezel(ui: &egui::Ui, painter: &egui::Painter, rect: egui::Rect) {
    let id = egui::Id::new("waveform_bezel_texture");
    let texture = match ui
        .ctx()
        .data(|data| data.get_temp::<egui::TextureHandle>(id))
    {
        Some(texture) => texture,
        None => {
            // Size comes from the PNG header rather than being hardcoded here,
            // so re-exporting the bezel at another resolution needs no code change.
            let decoded =
                image::load_from_memory(include_bytes!("../../../assets/waveform-bezel.png"))
                    .expect("waveform-bezel.png failed to decode")
                    .to_rgba8();
            let image = egui::ColorImage::from_rgba_unmultiplied(
                [decoded.width() as usize, decoded.height() as usize],
                decoded.as_raw(),
            );
            let texture =
                ui.ctx()
                    .load_texture("waveform_bezel", image, egui::TextureOptions::LINEAR);
            ui.ctx()
                .data_mut(|data| data.insert_temp(id, texture.clone()));
            texture
        }
    };
    let edge = BEZEL_EDGE.min(rect.width() * 0.5).min(rect.height() * 0.5);
    let xs = [
        rect.left(),
        rect.left() + edge,
        rect.right() - edge,
        rect.right(),
    ];
    let ys = [
        rect.top(),
        rect.top() + edge,
        rect.bottom() - edge,
        rect.bottom(),
    ];
    let uv = [0.0, BEZEL_UV_INSET, 1.0 - BEZEL_UV_INSET, 1.0];
    for row in 0..3 {
        for col in 0..3 {
            if row == 1 && col == 1 {
                continue;
            }
            painter.image(
                texture.id(),
                egui::Rect::from_min_max(
                    egui::pos2(xs[col], ys[row]),
                    egui::pos2(xs[col + 1], ys[row + 1]),
                ),
                egui::Rect::from_min_max(
                    egui::pos2(uv[col], uv[row]),
                    egui::pos2(uv[col + 1], uv[row + 1]),
                ),
                Color32::WHITE,
            );
        }
    }
}

fn draw_peaks(
    painter: &egui::Painter,
    plot_rect: egui::Rect,
    view_range: (f32, f32),
    peaks: &[(f32, f32)],
    is_empty: bool,
) {
    let visible_start = view_range.0.max(0.0);
    let visible_end = view_range.1.min(1.0);

    if is_empty || peaks.is_empty() {
        painter.text(
            plot_rect.center(),
            egui::Align2::CENTER_CENTER,
            "Waiting for audio signal...",
            theme::font_body(),
            theme::muted(),
        );
    } else if theme::is_monochrome() {
        draw_envelope_peaks(painter, plot_rect, view_range, peaks);
    } else {
        let n = peaks.len() as f32;
        let max_peak = peaks.iter().fold(0.0_f32, |acc, &(l, r)| acc.max(l.max(r)));
        // Each time bucket is a bottom-up column of horizontal LED segments.
        let pitch = 6.0;
        let baseline = BEZEL_EDGE + 2.0;
        let height = (plot_rect.height() - 2.0 * baseline).max(0.0);
        let segment_width = (plot_rect.width()
            / num_columns_for_view(peaks.len(), visible_start, visible_end, view_range))
        .min(5.0);
        for (i, (l, r)) in peaks.iter().enumerate() {
            let t = visible_start + (i as f32 + 0.5) / n * (visible_end - visible_start);
            let x = x_at_t(t, plot_rect, view_range);
            let raw_amp = l.max(*r).clamp(0.0, 1.0);
            let amplitude = if max_peak > 1e-6 {
                raw_amp / max_peak
            } else {
                0.0
            };
            // Silence (including gaps recorded between takes) draws no dashes at all; any real
            // signal shows at least one.
            let count = if raw_amp < SILENCE_FLOOR {
                0
            } else {
                (amplitude * height / pitch).floor() as i32 + 1
            };
            for row in 0..count {
                let y = plot_rect.bottom() - baseline - row as f32 * pitch;
                let color = dash_colour(row as f32 * pitch / height.max(1.0));
                painter.line_segment(
                    [
                        egui::pos2(x - segment_width * 0.5, y),
                        egui::pos2(x + segment_width * 0.5, y),
                    ],
                    egui::Stroke::new(2.0_f32, color),
                );
            }
        }
    }
}

/// Peak level below which a column counts as silent and draws no dashes (about -80 dBFS).
const SILENCE_FLOOR: f32 = 1e-4;

/// Dash colours from the bottom of the plot (quiet) to the top (loudest peaks).
const DASH_STOPS: [Color32; 4] = [
    Color32::from_rgb(0x8B, 0x5C, 0xF6), // purple
    Color32::from_rgb(0xD9, 0x46, 0xEF), // magenta
    Color32::from_rgb(0xF9, 0x73, 0x16), // orange
    Color32::from_rgb(0xFB, 0xBF, 0x24), // amber
];

/// The colour of a dash at `level` (0 = bottom of the plot, 1 = top), blended between the stops.
fn dash_colour(level: f32) -> Color32 {
    let pos = level.clamp(0.0, 1.0) * (DASH_STOPS.len() - 1) as f32;
    let i = (pos.floor() as usize).min(DASH_STOPS.len() - 2);
    DASH_STOPS[i].lerp_to_gamma(DASH_STOPS[i + 1], pos - i as f32)
}

/// The original monochrome waveform: a symmetric filled envelope with a bright contour.
fn draw_envelope_peaks(
    painter: &egui::Painter,
    plot_rect: egui::Rect,
    view_range: (f32, f32),
    peaks: &[(f32, f32)],
) {
    let visible_start = view_range.0.max(0.0);
    let visible_end = view_range.1.min(1.0);
    let mid = plot_rect.center().y;
    let half_h = (plot_rect.height() * 0.5 - 2.0).max(6.0);
    let n = peaks.len() as f32;
    let max_peak = peaks.iter().fold(0.0_f32, |acc, &(l, r)| acc.max(l.max(r)));

    let outer_fill = Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 89);
    let mid_fill = Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 153);
    let core_fill = Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 217);
    let contour_stroke = egui::Stroke::new(1.0_f32, theme::text());

    let mut prev_top: Option<egui::Pos2> = None;
    let mut prev_bot: Option<egui::Pos2> = None;

    for (i, (l, r)) in peaks.iter().enumerate() {
        let t = visible_start + (i as f32 + 0.5) / n * (visible_end - visible_start);
        let x = x_at_t(t, plot_rect, view_range);
        let raw_amp = l.max(*r).clamp(0.0, 1.0);
        let norm_amp = if max_peak > 1e-6 {
            (raw_amp / max_peak).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let bar_h = if norm_amp > 0.001 {
            (norm_amp * half_h).max(1.5)
        } else {
            1.0
        };
        let y0 = mid - bar_h;
        let y1 = mid + bar_h;

        painter.line_segment(
            [egui::pos2(x, y0), egui::pos2(x, y1)],
            egui::Stroke::new(1.25_f32, outer_fill),
        );
        let mid_h = (bar_h * 0.68).max(0.8);
        painter.line_segment(
            [egui::pos2(x, mid - mid_h), egui::pos2(x, mid + mid_h)],
            egui::Stroke::new(1.25_f32, mid_fill),
        );
        let core_h = (bar_h * 0.36).max(0.6);
        painter.line_segment(
            [egui::pos2(x, mid - core_h), egui::pos2(x, mid + core_h)],
            egui::Stroke::new(1.25_f32, core_fill),
        );

        let top_pt = egui::pos2(x, y0);
        let bot_pt = egui::pos2(x, y1);
        if let (Some(pt), Some(pb)) = (prev_top, prev_bot) {
            painter.line_segment([pt, top_pt], contour_stroke);
            painter.line_segment([pb, bot_pt], contour_stroke);
        }
        prev_top = Some(top_pt);
        prev_bot = Some(bot_pt);
    }
}

fn num_columns_for_view(count: usize, start: f32, end: f32, view: (f32, f32)) -> f32 {
    let fraction = ((end - start) / (view.1 - view.0)).max(f32::EPSILON);
    (count as f32 / fraction).max(1.0)
}

/// Frames scanned per ring-lock hold while computing peaks.
///
/// The audio thread takes the same lock every PipeWire cycle (2.7 ms at a 128-frame quantum).
/// Scanning a long capture in one hold made it miss cycles, which glitched every stream in the
/// graph (e.g. a browser playing alongside). ~16k frames keeps each hold in the tens of
/// microseconds.
const PEAK_FRAMES_PER_LOCK: usize = 16_384;

/// Peaks for `buckets` across a normalized view, yielding the ring lock to a waiting audio thread
/// between chunks so a long capture never stalls `process()`.
fn peaks_yielding(
    ring: &Mutex<RingBuffer>,
    buckets: usize,
    view_start: f32,
    view_end: f32,
) -> Vec<(f32, f32)> {
    let mut guard = ring.lock();
    let Some(window) = guard.peak_window(view_start, view_end) else {
        return Vec::new();
    };
    let frames_per_bucket = window.1 / buckets.max(1) + 1;
    let mut peaks = Vec::with_capacity(buckets);
    let mut scanned = 0;
    for b in 0..buckets {
        peaks.push(guard.bucket_peak(window, buckets, b));
        scanned += frames_per_bucket;
        if scanned >= PEAK_FRAMES_PER_LOCK {
            MutexGuard::bump(&mut guard);
            scanned = 0;
        }
    }
    peaks
}

/// Peaks and playhead for this frame.
///
/// The peak scan yields the ring lock between chunks (see [`peaks_yielding`]); all guards are
/// dropped before interaction can mutate the ring, so repainting never competes with an edit.
fn waveform_snapshot(
    ed: &mut EditorState,
    num_buckets: usize,
    visible_buckets: usize,
    visible_start: f32,
    visible_end: f32,
) -> (Vec<(f32, f32)>, Option<f32>) {
    let freeze = ed.freeze_view;
    let mut frozen = ed.frozen_peaks.take();
    let peaks = if freeze {
        let needs_snap = frozen.as_ref().is_none_or(|v| v.len() != num_buckets);
        if needs_snap {
            frozen = Some(peaks_yielding(&ed.ring, num_buckets, 0.0, 1.0));
        }
        let snap = frozen.as_ref().expect("snapshot was just populated");
        if snap.is_empty() {
            Vec::new()
        } else {
            (0..visible_buckets)
                .map(|i| {
                    let t = visible_start
                        + (i as f32 + 0.5) / visible_buckets as f32 * (visible_end - visible_start);
                    snap[((t * snap.len() as f32) as usize).min(snap.len() - 1)]
                })
                .collect()
        }
    } else {
        peaks_yielding(&ed.ring, visible_buckets, visible_start, visible_end)
    };
    let playhead = ed.ring.lock().playhead_fraction();
    ed.frozen_peaks = frozen;
    (peaks, playhead)
}

fn handle_pointer_interaction(
    ui: &mut egui::Ui,
    response: &egui::Response,
    plot_rect: egui::Rect,
    ed: &mut EditorState,
) -> bool {
    // Read the pointer from global input instead of `response.hover_pos()`: egui clears a
    // widget's hover flag while a button is held and the pointer is over another widget (or
    // over this widget before the click is granted), so hover-derived positions go stale
    // mid-gesture. `interact_pos` stays valid for as long as the pointer is in the window.
    let input = ui.input(|i| i.clone());
    let view = ed.view_range;
    let pointer = input.pointer.interact_pos();
    let pointer_in_plot = pointer.filter(|p| plot_rect.contains(*p));
    let press_pos = input.pointer.press_origin();
    let primary_pressed = input.pointer.button_pressed(egui::PointerButton::Primary);
    let primary_down = input.pointer.button_down(egui::PointerButton::Primary);
    let primary_released = input.pointer.button_released(egui::PointerButton::Primary);
    let secondary_pressed = input.pointer.button_pressed(egui::PointerButton::Secondary);
    let secondary_down = input.pointer.button_down(egui::PointerButton::Secondary);
    let secondary_released = input
        .pointer
        .button_released(egui::PointerButton::Secondary);
    // While a selection loops, a drag outside the brace scrubs the captured audio under the fixed
    // loop instead of drawing a new selection.
    let (looping, timeline_frames) = {
        let ring = ed.ring.lock();
        (
            ed.selection.is_some() && ring.is_looping(),
            ring.capacity_frames(),
        )
    };

    let mut hovering_edge = false;
    let mut hovering_inside_sel = false;
    if let (Some(pos), Some((a, b))) = (pointer_in_plot, ed.selection) {
        let x0 = x_at_t(a.min(b), plot_rect, view);
        let x1 = x_at_t(a.max(b), plot_rect, view);
        if (pos.x - x0).abs() <= EDGE_GRAB_PX || (pos.x - x1).abs() <= EDGE_GRAB_PX {
            hovering_edge = true;
        } else if pos.x > x0 && pos.x < x1 {
            hovering_inside_sel = true;
        }
    }

    if ed.is_panning {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    } else if hovering_edge {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    } else if hovering_inside_sel || (looping && pointer_in_plot.is_some()) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
    } else if pointer_in_plot.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    }

    // Zoom with scroll wheel (cursor‑centered)
    if let Some(pos) = pointer_in_plot {
        let scroll = ui.input(|i| i.raw_scroll_delta.y);
        if scroll != 0.0 && plot_rect.contains(pos) {
            let cursor_t = ((pos.x - plot_rect.left()) / plot_rect.width()).clamp(0.0, 1.0);
            let factor = if scroll > 0.0 { 0.85 } else { 1.15 };
            let (start, end) = ed.view_range;
            let range = end - start;
            let new_range = (range * factor).clamp(0.01, 1.0);
            let cursor_abs = start + cursor_t * range;
            let new_start = clamp_view_start(cursor_abs - cursor_t * new_range, new_range);
            let new_end = new_start + new_range;
            ed.view_range = (new_start, new_end);
        }
    }

    // Double‑click resets zoom to full view
    if response.double_clicked() && pointer_in_plot.is_some() {
        ed.view_range = (0.0, 1.0);
    }

    // Right‑click drag pans the zoomed window through the buffer. Selection work is bound to
    // the left button, so the right button is free to pan anywhere on the plot, including
    // over an existing selection edge.

    // Start pan from wherever the press landed.
    if secondary_pressed {
        if let Some(pos) = press_pos.or(pointer) {
            if plot_rect.contains(pos) {
                ed.is_panning = true;
                ed.pan_start_pos = Some((pos.x - plot_rect.left()) / plot_rect.width());
                ed.pan_start_range = ed.view_range;
            }
        }
    }

    // Continue pan: the pointer is free to leave the plot while the button is held. A drag
    // across `fraction` of the plot width shifts the view by that fraction of its own span,
    // so the sample under the pointer stays under the pointer.
    if let (true, Some(start_t), Some(pos)) = (ed.is_panning, ed.pan_start_pos, pointer) {
        let cur_t = (pos.x - plot_rect.left()) / plot_rect.width();
        let (orig_start, orig_end) = ed.pan_start_range;
        let range = (orig_end - orig_start).clamp(0.0, 1.0);
        let new_start = clamp_view_start(orig_start - (cur_t - start_t) * range, range);
        ed.view_range = (new_start, new_start + range);
    }

    // End pan whenever the button is no longer held, so a release over another widget can
    // never leave the editor stuck in panning mode.
    if ed.is_panning && !secondary_down {
        ed.is_panning = false;
        ed.pan_start_pos = None;
        commit_pan_past_now(ed);
    }

    // Selection editing is left-button only. It is driven by explicit primary-button events
    // instead of `Response::drag_*`, because egui reports a widget drag for *any* pointer
    // button, which is how right-drags used to draw a selection as well.
    if !ed.is_panning {
        if primary_pressed {
            if let Some(pos) = press_pos.filter(|p| {
                plot_rect.contains(*p) && (0.0..=1.0).contains(&t_at_x(p.x, plot_rect, view))
            }) {
                let t = t_at_x(pos.x, plot_rect, view).clamp(0.0, 1.0);
                ed.selection_body_press = false;
                ed.edge_drag = false;
                // Never inherit a scrub from a gesture whose release we did not see.
                ed.loop_slide = None;
                if let Some((a, b)) = ed.selection {
                    let (start_n, end_n) = (a.min(b), a.max(b));
                    let x0 = x_at_t(start_n, plot_rect, view);
                    let x1 = x_at_t(end_n, plot_rect, view);
                    if (pos.x - x0).abs() <= EDGE_GRAB_PX {
                        ed.drag_anchor = Some(end_n);
                        ed.selection = Some((t, end_n));
                        ed.edge_drag = true;
                    } else if (pos.x - x1).abs() <= EDGE_GRAB_PX {
                        ed.drag_anchor = Some(start_n);
                        ed.selection = Some((start_n, t));
                        ed.edge_drag = true;
                    } else if pos.x > x0 && pos.x < x1 {
                        // A press inside the brace starts a clip drag for the DAW. A left drag
                        // never draws a new selection on top of an existing one.
                        ed.drag_anchor = None;
                        ed.selection_body_press = true;
                    } else if looping {
                        // Looping: dragging outside the brace moves the captured audio itself, so
                        // new material slides into the loop without stopping or moving the brace.
                        ed.drag_anchor = None;
                        ed.loop_slide = Some(LoopSlide {
                            anchor: t,
                            applied: 0,
                        });
                    } else {
                        // A press outside the brace starts a fresh selection and discards the
                        // old one; `Esc` is the way to clear it and start over.
                        ed.drag_anchor = Some(t);
                        ed.selection = Some((t, t));
                    }
                } else {
                    ed.drag_anchor = Some(t);
                    ed.selection = Some((t, t));
                }
            }
        } else if primary_down {
            if let Some(pos) = pointer {
                let t = t_at_x(pos.x, plot_rect, view).clamp(0.0, 1.0);
                if ed.loop_slide.is_some() {
                    apply_loop_slide(ed, t, timeline_frames);
                } else if let Some(anchor) = ed.drag_anchor {
                    ed.selection = Some((anchor, t));
                    // A running loop follows the brace live, so widening the selection auditions
                    // the wider range without stopping and restarting.
                    if ed.edge_drag && looping {
                        ed.ring.lock().resize_loop(anchor.min(t), anchor.max(t));
                    }
                } else if ed.selection_body_press && input.pointer.is_decidedly_dragging() {
                    ed.status = drag_out_selection(ed);
                    ed.selection_body_press = false;
                }
            }
        }
    }

    // Right button does double duty: a drag pans the view (handled above), while a press and
    // release that never travelled far enough to pan toggles selection playback.
    if secondary_pressed {
        if let Some(pos) = press_pos.or(pointer) {
            if plot_rect.contains(pos) {
                ed.sec_press = Some((pos, false));
            }
        }
    }
    if let (Some((origin, moved)), Some(pos)) = (ed.sec_press, pointer) {
        ed.sec_press = Some((origin, moved || (pos - origin).length() > SEC_CLICK_SLOP_PX));
    }
    if secondary_released {
        if let Some((origin, moved)) = ed.sec_press.take() {
            if !moved && plot_rect.contains(origin) {
                ed.status = toggle_playback(ed);
            }
        }
    }

    // Finish the left-button gesture: drop click-without-drag selections and clear the anchor.
    if primary_released {
        ed.selection_body_press = false;
        ed.edge_drag = false;
        ed.loop_slide = None;
        if ed.drag_anchor.take().is_some() {
            if let Some((a, b)) = ed.selection {
                let span = (view.1 - view.0).max(f32::EPSILON);
                if (b - a).abs() / span * plot_rect.width() < 2.0 {
                    ed.selection = None;
                    // A vanished brace must not leave a loop playing with nothing to show for it.
                    pause_playback_off_lock(ed);
                }
            }
        }
    }

    hovering_edge
}

/// Keep a `range`-wide view overlapping the timeline by at least 10%.
///
/// Panning may reveal empty space on either side, including past "now" at the right, even at
/// full zoom-out.
fn clamp_view_start(start: f32, range: f32) -> f32 {
    start.clamp(-0.9 * range, 1.0 - 0.1 * range)
}

/// Turn a pan past "now" into a gap on the tape, so the record point is back at the right edge.
///
/// While dragging, the view slides and leaves empty space to the right of the newest audio. On
/// release that empty stretch is recorded as silence and the view shifts by the same amount, so
/// the picture does not move: the old audio stays pushed left and new audio fills in from the
/// right edge. This is how you leave space between takes: record, pause, drag left, resume.
/// Skipped while playback runs, since it reads the current layout.
fn commit_pan_past_now(ed: &mut EditorState) {
    let (start, end) = ed.view_range;
    let excess = end - 1.0;
    if excess <= 0.0 {
        return;
    }
    let mut guard = ed.ring.lock();
    if guard.is_playing() {
        return;
    }
    let mut remaining = (f64::from(excess) * guard.capacity_frames() as f64).round() as usize;
    // Same chunking as the peak scan: never hold the lock long enough to stall `process()`.
    while remaining > 0 {
        let written = guard.write_silence(remaining.min(PEAK_FRAMES_PER_LOCK));
        if written == 0 {
            return;
        }
        remaining -= written;
        MutexGuard::bump(&mut guard);
    }
    drop(guard);
    ed.view_range = (start - excess, 1.0);
    // A frozen view must show the gap too.
    ed.frozen_peaks = None;
}

/// Rotate the captured audio so it follows the pointer under the fixed loop.
///
/// The brace and the playhead stay put; the audio moves by `pointer_t - anchor` frames, wrapping
/// inside the filled capture, and the loop keeps auditioning whatever is underneath it.
fn apply_loop_slide(ed: &mut EditorState, pointer_t: f32, timeline_frames: usize) {
    let Some(mut slide) = ed.loop_slide else {
        return;
    };
    if timeline_frames == 0 {
        return;
    }
    let desired = ((pointer_t - slide.anchor) * timeline_frames as f32).round() as i64;
    let delta = desired - slide.applied;
    if delta == 0 {
        return;
    }
    slide.applied += ed.ring.lock().shift_content(delta);
    ed.loop_slide = Some(slide);
}

#[allow(clippy::too_many_arguments)]
fn draw_selection_overlay(
    painter: &egui::Painter,
    plot_rect: egui::Rect,
    mid: f32,
    a: f32,
    b: f32,
    active_edge: bool,
    view_range: (f32, f32),
) {
    let start_n = a.min(b);
    let end_n = a.max(b);
    let (view_start, view_end) = view_range;
    if end_n < view_start || start_n > view_end {
        return;
    }
    let x0 =
        plot_rect.left() + ((start_n - view_start) / (view_end - view_start)) * plot_rect.width();
    let x1 = (plot_rect.left()
        + ((end_n - view_start) / (view_end - view_start)) * plot_rect.width())
    .max(x0 + 2.0);
    let glass = plot_rect.shrink(BEZEL_EDGE);
    let sel_rect = egui::Rect::from_min_max(
        egui::pos2(x0, glass.top() + 1.0),
        egui::pos2(x1, glass.bottom() - 1.0),
    );

    painter.rect_filled(
        sel_rect,
        egui::CornerRadius::ZERO,
        Color32::from_rgba_unmultiplied(0xDB, 0x9D, 0x44, 40),
    );
    painter.rect_stroke(
        sel_rect,
        egui::CornerRadius::ZERO,
        egui::Stroke::new(1.0_f32, theme::accent()),
        egui::StrokeKind::Inside,
    );

    let handle_w = 6.0;
    let handle_h = 28.0_f32.min((plot_rect.height() - 6.0).max(8.0));
    let handle_color = if active_edge {
        theme::accent_hover()
    } else {
        theme::accent()
    };
    for &edge_x in &[x0, x1] {
        if edge_x < plot_rect.left() || edge_x > plot_rect.right() {
            continue;
        }
        let h_rect = egui::Rect::from_center_size(
            egui::pos2(
                edge_x.clamp(plot_rect.left() + 3.0, plot_rect.right() - 3.0),
                mid,
            ),
            egui::vec2(handle_w, handle_h),
        );
        painter.rect_filled(h_rect, egui::CornerRadius::ZERO, handle_color);
        painter.line_segment(
            [
                egui::pos2(h_rect.center().x, h_rect.top() + 6.0),
                egui::pos2(h_rect.center().x, h_rect.bottom() - 6.0),
            ],
            egui::Stroke::new(1.0_f32, theme::bg()),
        );
    }
}

fn draw_playhead(
    painter: &egui::Painter,
    plot_rect: egui::Rect,
    view_range: (f32, f32),
    playhead: Option<f32>,
) {
    let Some(t) = playhead else {
        return;
    };
    let (view_start, view_end) = view_range;
    if t < view_start || t > view_end {
        return;
    }
    let x = x_at_t(t, plot_rect, view_range);
    let glass = plot_rect.shrink(BEZEL_EDGE);
    painter.line_segment(
        [
            egui::pos2(x, glass.top() + 1.0),
            egui::pos2(x, glass.bottom() - 1.0),
        ],
        egui::Stroke::new(1.5_f32, theme::accent_hover()),
    );
    let tri_w = 4.0;
    let tri_h = 6.0_f32.min(glass.height() * 0.4);
    painter.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(x - tri_w, glass.top() + 1.0),
            egui::pos2(x + tri_w, glass.top() + 1.0),
            egui::pos2(x, glass.top() + 1.0 + tri_h),
        ],
        theme::accent_hover(),
        egui::Stroke::NONE,
    ));
}

fn draw_state_stamp(painter: &egui::Painter, plot_rect: egui::Rect, stamp_text: &str) {
    let galley = painter.layout_no_wrap(stamp_text.to_string(), theme::font_small(), theme::text());
    let stamp_w = galley.size().x + 20.0;
    let stamp_h = 24.0;
    let glass = plot_rect.shrink(BEZEL_EDGE);
    let stamp_rect = egui::Rect::from_min_size(
        egui::pos2(glass.right() - stamp_w - 10.0, glass.top() + 10.0),
        egui::vec2(stamp_w, stamp_h),
    );
    painter.rect_filled(
        stamp_rect,
        egui::CornerRadius::same(theme::CONTROL_RADIUS),
        theme::bg(),
    );
    painter.rect_stroke(
        stamp_rect,
        egui::CornerRadius::same(theme::CONTROL_RADIUS),
        egui::Stroke::new(1.0_f32, theme::text()),
        egui::StrokeKind::Inside,
    );
    painter.galley(
        egui::pos2(
            stamp_rect.center().x - galley.size().x * 0.5,
            stamp_rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        theme::text(),
    );
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use parking_lot::Mutex;
    use pirate_sampler_dsp::RingBuffer;

    use super::*;

    const START: egui::Pos2 = egui::pos2(300.0, 150.0);

    /// Headless egui harness: drives draw_waveform_card with synthetic pointer input.
    struct Harness {
        ctx: egui::Context,
        ed: EditorState,
    }

    impl Harness {
        fn new(view: (f32, f32), selection: Option<(f32, f32)>) -> Self {
            // One second of timeline, so `fill(48_000)` fills it exactly.
            let ring = RingBuffer::with_capacity(48_000.0, 48_000);
            let mut ed = EditorState::new(Arc::new(Mutex::new(ring)));
            ed.view_range = view;
            ed.selection = selection;
            Self {
                ctx: egui::Context::default(),
                ed,
            }
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 300.0),
                )),
                events,
                ..Default::default()
            };
            let ctx = self.ctx.clone();
            let ed = &mut self.ed;
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    draw_waveform_card(ui, ed, ui.available_height(), false, false);
                });
            });
        }

        /// Record `frames` frames so playback has audio to read.
        fn fill(&mut self, frames: usize) {
            let mut ring = self.ed.ring.lock();
            for i in 0..frames {
                ring.write_frame(i as f32, -(i as f32));
            }
        }

        fn hover(&mut self, pos: egui::Pos2) {
            self.frame(vec![egui::Event::PointerMoved(pos)]);
            self.frame(vec![egui::Event::PointerMoved(pos)]);
        }

        fn button(&mut self, pos: egui::Pos2, button: egui::PointerButton, pressed: bool) {
            self.frame(vec![egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::default(),
            }]);
        }

        fn drag(&mut self, from: egui::Pos2, to: egui::Pos2, button: egui::PointerButton) {
            self.hover(from);
            self.button(from, button, true);
            for step in 1..=4 {
                let t = step as f32 / 4.0;
                self.frame(vec![egui::Event::PointerMoved(from + (to - from) * t)]);
            }
            self.button(to, button, false);
        }
    }

    #[test]
    fn right_drag_pans_zoomed_view() {
        // A selection covering the buffer must not block panning.
        let mut h = Harness::new((0.25, 0.5), Some((0.0, 1.0)));
        h.drag(
            START,
            START + egui::vec2(60.0, 0.0),
            egui::PointerButton::Secondary,
        );

        // 60 px of a ~600 px plot shifts a 25%-wide view by roughly 0.025.
        let start = h.ed.view_range.0;
        assert!(
            (0.21..0.24).contains(&start),
            "right-drag should pan by the drag distance, got {start}"
        );
        assert!(
            (h.ed.view_range.1 - start - 0.25).abs() < 1e-4,
            "panning must keep the zoom level, got {:?}",
            h.ed.view_range
        );
        assert!(!h.ed.is_panning, "release must end panning");
        assert_eq!(
            h.ed.selection,
            Some((0.0, 1.0)),
            "panning must not touch the selection"
        );
    }

    #[test]
    fn right_drag_right_pans_full_view_into_the_past() {
        let mut h = Harness::new((0.0, 1.0), None);
        h.drag(
            START,
            START + egui::vec2(80.0, 0.0),
            egui::PointerButton::Secondary,
        );
        assert!(h.ed.view_range.0 < 0.0, "{:?}", h.ed.view_range);
        assert!((h.ed.view_range.1 - h.ed.view_range.0 - 1.0).abs() < 1e-5);
        assert_eq!(h.ed.selection, None);
    }

    #[test]
    fn right_drag_left_pushes_the_audio_left_and_keeps_now_at_the_right_edge() {
        let mut h = Harness::new((0.0, 1.0), None);
        h.fill(48_000);
        h.drag(
            START,
            START - egui::vec2(120.0, 0.0),
            egui::PointerButton::Secondary,
        );
        // The view snaps back so the record point is the right edge again...
        assert_eq!(h.ed.view_range.1, 1.0, "{:?}", h.ed.view_range);
        assert!(
            (h.ed.view_range.0 - 0.0).abs() < 1e-5,
            "{:?}",
            h.ed.view_range
        );
        // ...and the dragged-open space is now silence at the newest end of the tape.
        let ring = h.ed.ring.lock();
        let newest = ring.read_logical(ring.filled_frames() - 1).unwrap();
        assert_eq!(newest, (0.0, 0.0));
        // Frames were valued by index, so the oldest survivor's value is how many fell off.
        let gap = ring.read_logical(0).unwrap().0 as usize;
        assert!(
            (8_000..12_000).contains(&gap),
            "about 120/600 of the plot became silence, got {gap} frames"
        );
    }

    #[test]
    fn pause_drag_left_resume_leaves_a_gap_between_takes() {
        let mut h = Harness::new((0.0, 1.0), None);
        h.fill(24_000); // first take
        h.ed.ring.lock().set_paused(true);
        h.drag(
            START,
            START - egui::vec2(120.0, 0.0),
            egui::PointerButton::Secondary,
        );
        assert_eq!(
            h.ed.view_range.1, 1.0,
            "the record point is back at the right edge"
        );
        h.ed.ring.lock().set_paused(false);
        h.ed.ring.lock().write_frame(9.0, -9.0); // second take

        let ring = h.ed.ring.lock();
        let filled = ring.filled_frames();
        assert_eq!(ring.read_logical(filled - 1), Some((9.0, -9.0)));
        assert_eq!(
            ring.read_logical(filled - 2),
            Some((0.0, 0.0)),
            "silence before take two"
        );
        let first_take_end = (0..filled)
            .rev()
            .find(|&i| ring.read_logical(i).unwrap().0 == 23_999.0)
            .expect("the first take is still in the buffer");
        let gap = filled - 1 - first_take_end - 1;
        assert!((8_000..12_000).contains(&gap), "gap of {gap} frames");
    }

    #[test]
    fn right_drag_never_draws_a_selection() {
        let mut h = Harness::new((0.25, 0.5), None);
        h.drag(
            START,
            START + egui::vec2(80.0, 0.0),
            egui::PointerButton::Secondary,
        );

        assert_eq!(h.ed.selection, None, "right-drag must not select");
        assert!(h.ed.view_range.0 < 0.25, "right-drag must still pan");
    }

    #[test]
    fn left_drag_selects_audio_after_panning() {
        let mut h = Harness::new((-0.2, 0.8), None);
        h.drag(
            egui::pos2(200.0, 150.0),
            egui::pos2(380.0, 150.0),
            egui::PointerButton::Primary,
        );
        let (a, b) = h.ed.selection.expect("left drag should select");
        assert!(
            (0.1..0.2).contains(&a),
            "selection start must match the panned view: {a}"
        );
        assert!(
            (0.4..0.5).contains(&b),
            "selection end must match the panned view: {b}"
        );
    }

    #[test]
    fn left_click_without_drag_leaves_no_selection() {
        let mut h = Harness::new((0.0, 1.0), None);
        h.hover(START);
        h.button(START, egui::PointerButton::Primary, true);
        h.button(START, egui::PointerButton::Primary, false);

        assert_eq!(h.ed.selection, None, "a bare left click must not select");
    }

    #[test]
    fn left_drag_draws_a_selection() {
        let mut h = Harness::new((0.0, 1.0), None);
        h.drag(
            egui::pos2(200.0, 150.0),
            egui::pos2(380.0, 150.0),
            egui::PointerButton::Primary,
        );

        let (a, b) = h.ed.selection.expect("left drag should select");
        assert!(
            b - a > 0.1,
            "selection should follow the drag, got {a}..{b}"
        );
        assert_eq!(h.ed.view_range, (0.0, 1.0), "selecting must not pan");
        assert!(!h.ed.selection_body_press);
    }

    #[test]
    fn press_inside_the_brace_arms_a_clip_drag_instead_of_a_new_selection() {
        let mut h = Harness::new((0.0, 1.0), Some((0.25, 0.5)));
        h.fill(48_000);
        assert!(h.ed.ring.lock().loop_range(0.25, 0.5, 0.25));

        // Well inside the brace, away from both edge handles.
        let inside = egui::pos2(250.0, 150.0);
        h.hover(inside);
        h.button(inside, egui::PointerButton::Primary, true);

        assert_eq!(
            h.ed.selection,
            Some((0.25, 0.5)),
            "a press inside the brace must not draw a new selection"
        );
        assert!(
            h.ed.selection_body_press,
            "a press inside the brace must arm the clip drag-out"
        );
        assert_eq!(h.ed.drag_anchor, None, "no new selection anchor");
        assert_eq!(h.ed.loop_slide, None, "inside the brace must not scrub");
        assert!(h.ed.ring.lock().is_playing(), "the loop must keep running");

        h.button(inside, egui::PointerButton::Primary, false);
        assert!(!h.ed.selection_body_press, "release must disarm the drag");
    }

    #[test]
    fn drag_outside_the_loop_moves_the_audio_under_it() {
        let mut h = Harness::new((0.0, 1.0), Some((0.25, 0.5)));
        h.fill(48_000);
        assert!(h.ed.ring.lock().loop_range(0.25, 0.5, 0.25));

        h.drag(
            egui::pos2(480.0, 150.0),
            egui::pos2(420.0, 150.0),
            egui::PointerButton::Primary,
        );

        assert_eq!(
            h.ed.selection,
            Some((0.25, 0.5)),
            "scrubbing must not move the loop brace"
        );
        let shift = h.ed.ring.lock().shift_frames();
        assert!(
            (-6_000..=-4_000).contains(&shift),
            "dragging left must move earlier audio under the loop, got {shift}"
        );
        assert!(
            h.ed.ring.lock().is_playing(),
            "scrubbing must not stop the loop"
        );
        assert_eq!(h.ed.loop_slide, None, "release must end the scrub");
        assert!(
            h.ed.ring.lock().read_logical(12_000) != Some((12_000.0, -12_000.0)),
            "the loop must now read different audio"
        );
    }

    #[test]
    fn dragging_the_loop_edge_resizes_the_running_loop() {
        let mut h = Harness::new((0.0, 1.0), Some((0.25, 0.5)));
        h.fill(48_000);
        assert!(h.ed.ring.lock().loop_range(0.25, 0.5, 0.25));

        // The right brace sits at x ~= 300; drag it right to widen the loop.
        h.drag(
            egui::pos2(300.0, 150.0),
            egui::pos2(373.0, 150.0),
            egui::PointerButton::Primary,
        );

        let (start, end) = h.ed.selection.expect("the brace is still selected");
        assert!(
            (start - 0.25).abs() < 0.01,
            "the far edge must stay put, got {start}"
        );
        assert!(
            (0.61..0.64).contains(&end),
            "the dragged edge must follow the pointer, got {end}"
        );
        assert!(
            h.ed.ring.lock().is_playing(),
            "resizing must not stop the loop"
        );
        assert!(!h.ed.edge_drag, "release must end the resize");

        // The wider window must reach past the old end (0.5 * 48_000 = 24_000 frames).
        let mut ring = h.ed.ring.lock();
        let mut max_seen = f32::MIN;
        for _ in 0..20_000 {
            if let Some((v, _)) = ring.next_playback_frame() {
                max_seen = max_seen.max(v);
            }
        }
        assert!(
            max_seen > 28_000.0,
            "the widened loop must play past the old end, saw {max_seen}"
        );
    }

    #[test]
    fn collapsing_a_playing_loop_stops_playback() {
        let mut h = Harness::new((0.0, 1.0), Some((0.25, 0.5)));
        h.fill(48_000);
        assert!(h.ed.ring.lock().loop_range(0.25, 0.5, 0.25));

        // The right brace is at x ~= 300; drag it onto the left brace at x ~= 154.
        h.drag(
            egui::pos2(300.0, 150.0),
            egui::pos2(155.5, 150.0),
            egui::PointerButton::Primary,
        );

        assert_eq!(h.ed.selection, None, "a sub-2px brace is discarded");
        assert!(
            !h.ed.ring.lock().is_playing(),
            "a discarded brace must not leave audio looping"
        );
    }

    #[test]
    fn right_click_toggles_playback_without_selection() {
        let mut h = Harness::new((0.0, 1.0), None);
        h.fill(48_000);
        h.hover(START);
        h.button(START, egui::PointerButton::Secondary, true);
        h.button(START, egui::PointerButton::Secondary, false);

        assert!(
            h.ed.ring.lock().is_playing(),
            "a right click must start playback"
        );
        h.button(START, egui::PointerButton::Secondary, true);
        h.button(START, egui::PointerButton::Secondary, false);
        assert!(
            !h.ed.ring.lock().is_playing(),
            "second click stops playback"
        );
        assert_eq!(h.ed.view_range, (0.0, 1.0), "a right click must not pan");
    }

    #[test]
    fn right_click_loops_the_selection_until_clicked_again() {
        let mut h = Harness::new((0.0, 1.0), Some((0.0, 0.8)));
        h.fill(48_000);
        h.hover(START);
        h.button(START, egui::PointerButton::Secondary, true);
        h.button(START, egui::PointerButton::Secondary, false);

        {
            let mut ring = h.ed.ring.lock();
            assert!(ring.is_playing(), "a right click must start playback");
            assert_eq!(ring.playhead_fraction(), Some(0.0));
            for _ in 0..48_000 {
                assert!(ring.next_playback_frame().is_some(), "selection must loop");
            }
            assert!(ring.is_playing());
        }
        h.button(START, egui::PointerButton::Secondary, true);
        h.button(START, egui::PointerButton::Secondary, false);
        assert!(
            !h.ed.ring.lock().is_playing(),
            "second click stops the loop"
        );
    }

    #[test]
    fn right_drag_pans_without_starting_playback() {
        let mut h = Harness::new((0.25, 0.5), None);
        h.fill(48_000);
        h.drag(
            START,
            START + egui::vec2(60.0, 0.0),
            egui::PointerButton::Secondary,
        );

        assert!(
            !h.ed.ring.lock().is_playing(),
            "panning must not start playback"
        );
        assert!(h.ed.view_range.0 < 0.25, "right-drag must still pan");
    }

    #[test]
    fn dash_colours_run_purple_to_amber() {
        assert_eq!(dash_colour(0.0), DASH_STOPS[0]);
        assert_eq!(dash_colour(1.0), DASH_STOPS[3]);
        assert_eq!(dash_colour(2.0 / 3.0), DASH_STOPS[2]);
        // Out-of-range levels clamp instead of panicking.
        assert_eq!(dash_colour(-1.0), DASH_STOPS[0]);
        assert_eq!(dash_colour(5.0), DASH_STOPS[3]);
    }
}
