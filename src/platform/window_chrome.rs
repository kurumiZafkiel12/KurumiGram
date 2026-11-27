//! Native hit testing for the custom Windows title area.

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::ScreenToClient,
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            GetClientRect, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTLEFT, HTRIGHT,
            HTTOP, HTTOPLEFT, HTTOPRIGHT, IsZoomed, WM_NCDESTROY, WM_NCHITTEST,
        },
    },
};

pub const CHROME_HEIGHT: f32 = 36.0;
pub const RESIZE_EDGE: f32 = 5.0;
pub const CONTROL_WIDTH: f32 = 39.0;

static ATTACHED: AtomicBool = AtomicBool::new(false);
static PIXELS_PER_POINT: AtomicU32 = AtomicU32::new(1.0_f32.to_bits());

pub fn attach(frame: &eframe::Frame, scale: f32) {
    PIXELS_PER_POINT.store(scale.to_bits(), Ordering::Relaxed);
    if !ATTACHED.load(Ordering::Relaxed)
        && let Ok(handle) = frame.window_handle()
        && let RawWindowHandle::Win32(window) = handle.as_raw()
    {
        // SAFETY: eframe calls us on the thread owning the root window.
        let attached =
            unsafe { SetWindowSubclass(HWND(window.hwnd.get() as _), Some(subclass), 1, 0) };
        ATTACHED.store(attached.as_bool(), Ordering::Relaxed);
    }
}

unsafe extern "system" fn subclass(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _data: usize,
) -> LRESULT {
    // SAFETY: comctl32 supplies the live window and dispatch parameters.
    unsafe {
        if message == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(subclass), id);
            ATTACHED.store(false, Ordering::Relaxed);
        } else if message == WM_NCHITTEST {
            let mut point = POINT {
                x: lparam.0 as i16 as i32,
                y: (lparam.0 >> 16) as i16 as i32,
            };
            let mut client = RECT::default();
            if ScreenToClient(hwnd, &mut point).as_bool()
                && GetClientRect(hwnd, &mut client).is_ok()
                && let Some(hit) = hit_test(point, client, IsZoomed(hwnd).as_bool())
            {
                return LRESULT(hit as isize);
            }
        }
        DefSubclassProc(hwnd, message, wparam, lparam)
    }
}

fn hit_test(point: POINT, client: RECT, maximized: bool) -> Option<u32> {
    let scale = f32::from_bits(PIXELS_PER_POINT.load(Ordering::Relaxed));
    let edge = if maximized {
        0
    } else {
        (RESIZE_EDGE * scale).ceil() as i32
    };
    let (x, y) = (point.x, point.y);
    let (width, height) = (client.right, client.bottom);
    if !(0..width).contains(&x) || !(0..height).contains(&y) {
        return None;
    }
    let left = x < edge;
    let right = x >= width - edge;
    let top = y < edge;
    let bottom = y >= height - edge;
    let caption_end = width - edge - (3.0 * CONTROL_WIDTH * scale) as i32;
    match (left, right, top, bottom) {
        (true, _, true, _) => Some(HTTOPLEFT),
        (_, true, true, _) => Some(HTTOPRIGHT),
        (true, _, _, true) => Some(HTBOTTOMLEFT),
        (_, true, _, true) => Some(HTBOTTOMRIGHT),
        (true, _, _, _) => Some(HTLEFT),
        (_, true, _, _) => Some(HTRIGHT),
        (_, _, true, _) => Some(HTTOP),
        (_, _, _, true) => Some(HTBOTTOM),
        _ if y < (CHROME_HEIGHT * scale) as i32 && x < caption_end => Some(HTCAPTION),
        _ => None,
    }
}
