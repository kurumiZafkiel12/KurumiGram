//! Windows caption integrated into the app background.

use super::*;
use crate::platform::window_chrome::{self, CHROME_HEIGHT, CONTROL_WIDTH, RESIZE_EDGE};
use egui::{Role, Stroke, StrokeKind, UiBuilder, ViewportCommand, WidgetInfo};

pub(super) fn protect_capture(frame: &eframe::Frame, enabled: bool) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE};
    if let Ok(handle) = frame.window_handle() && let RawWindowHandle::Win32(window) = handle.as_raw() {
        let hwnd = window.hwnd.get() as _;
        let desired = if enabled { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
        return unsafe { SetWindowDisplayAffinity(hwnd, desired) != 0 };
    }
    false
}

pub(super) fn content_ui(ui: &mut Ui, frame: &eframe::Frame) -> Ui {
    window_chrome::attach(frame, ui.ctx().pixels_per_point());
    let window = ui.max_rect();
    let maximized = ui.input(|input| input.viewport().maximized.unwrap_or(false));
    let border = if maximized { 0.0 } else { RESIZE_EDGE };
    let inner = window.shrink(border);
    let bar = Rect::from_min_max(
        inner.left_top(),
        pos2(inner.right(), window.top() + CHROME_HEIGHT),
    );
    let controls_at = bar.right() - 3.0 * CONTROL_WIDTH;
    ui.painter().text(
        pos2(bar.left() + 16.0, bar.center().y),
        Align2::LEFT_CENTER,
        crate::APP_NAME,
        FontId::proportional(13.0),
        glass::ink(),
    );
    let controls = [
        (
            l!("Згорнути", "Minimize window"),
            ViewportCommand::Minimized(true),
        ),
        (
            if maximized {
                l!("Відновити розмір вікна", "Restore window")
            } else {
                l!("Розгорнути вікно", "Maximize window")
            },
            ViewportCommand::Maximized(!maximized),
        ),
        (l!("Закрити вікно", "Close window"), ViewportCommand::Close),
    ];
    for (index, (label, command)) in controls.into_iter().enumerate() {
        let rect = Rect::from_min_size(
            pos2(controls_at + index as f32 * CONTROL_WIDTH, bar.top()),
            vec2(CONTROL_WIDTH, bar.height()),
        );
        let response = ui.interact(
            rect,
            ui.scope_id().with(("window-control", index)),
            Sense::click(),
        );
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
        let clicked = response.clicked();
        let p = ui.painter();
        if response.hovered() || response.has_focus() {
            let fill = if index == 2 {
                Color32::from_rgba_unmultiplied(206, 57, 82, 115)
            } else {
                glass::veil(28)
            };
            p.rect_filled(rect.shrink(2.0), 8.0, fill);
        }
        let c = rect.center();
        let stroke = Stroke::new(1.25, glass::ink());
        let glyph = Rect::from_center_size(c, vec2(9.0, 9.0));
        match index {
            0 => {
                p.hline(glyph.x_range(), c.y + 2.0, stroke);
            }
            1 if maximized => {
                let back = glyph.translate(vec2(2.0, -2.0));
                p.line_segment([back.left_top(), back.right_top()], stroke);
                p.line_segment([back.right_top(), back.right_bottom()], stroke);
                p.rect_stroke(glyph, 1.0, stroke, StrokeKind::Inside);
            }
            1 => {
                p.rect_stroke(glyph, 1.0, stroke, StrokeKind::Inside);
            }
            _ => {
                p.line_segment([glyph.left_top(), glyph.right_bottom()], stroke);
                p.line_segment([glyph.left_bottom(), glyph.right_top()], stroke);
            }
        }
        response.on_hover_text(label);
        if clicked {
            ui.ctx().send_viewport_cmd(command);
        }
    }
    let body = Rect::from_min_max(pos2(inner.left(), bar.bottom()), inner.right_bottom());
    let mut content = ui.new_child(UiBuilder::new().id_salt("window-body").max_rect(body));
    content.set_clip_rect(body.intersect(ui.clip_rect()));
    content
}
