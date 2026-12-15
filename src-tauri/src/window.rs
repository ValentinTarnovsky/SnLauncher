//! Client windows: a title that says which instance it is, and a grid on the screen.

use crate::procs;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GW_OWNER, GetWindow, GetWindowRect, GetWindowTextW, IsIconic, IsZoomed, SMTO_ABORTIFHUNG,
    SPI_GETWORKAREA, SW_SHOWNOACTIVATE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOZORDER,
    SendMessageTimeoutW, SetWindowPos, ShowWindowAsync, SystemParametersInfoW, WM_SETTEXT,
};

/// `SN · Test Gens 2 · 1.21.11`.
pub fn title(name: &str, version: &str) -> String {
    format!("SN \u{b7} {name} \u{b7} {version}")
}

/// The client's game window: its largest visible window that no other window owns.
pub fn main_window(pid: u32) -> Option<HWND> {
    procs::top_windows()
        .into_iter()
        .filter(|&(hwnd, owner)| {
            // SAFETY: a window that closed in the meantime just reads as unowned.
            owner == pid && unsafe { GetWindow(hwnd, GW_OWNER) }.is_null()
        })
        .max_by_key(|&(hwnd, _)| {
            let r = rect_of(hwnd).unwrap_or_default();
            i64::from(r.w) * i64::from(r.h)
        })
        .map(|(hwnd, _)| hwnd)
}

fn text_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: the buffer and its length match. GetWindowTextW never blocks on another
    // process's window: it reads the cached caption.
    let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// Sets the client's window title unless it already has it (Minecraft changes it now and
/// then, so this runs on every guardian tick). Never waits on a frozen window.
pub fn retitle(pid: u32, title: &str) -> bool {
    let Some(hwnd) = main_window(pid) else {
        return false;
    };
    if text_of(hwnd) == title {
        return true;
    }
    let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let mut result = 0usize;
    // SAFETY: WM_SETTEXT is marshalled to the other process by Windows; `wide` lives through
    // the call, which gives up after 500 ms or at once on a hung window.
    let ok = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_SETTEXT,
            0,
            wide.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            500,
            &mut result,
        )
    };
    ok != 0
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl From<RECT> for Rect {
    fn from(r: RECT) -> Self {
        Self {
            x: r.left,
            y: r.top,
            w: r.right - r.left,
            h: r.bottom - r.top,
        }
    }
}

fn rect_of(hwnd: HWND) -> Option<Rect> {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: valid out pointer; a closed window just fails.
    (unsafe { GetWindowRect(hwnd, &mut r) } != 0).then(|| r.into())
}

/// The visible frame: without the invisible resize borders Windows 10 and 11 add.
fn frame_of(hwnd: HWND) -> Option<Rect> {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: the out buffer is a RECT of the size passed.
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            &mut r as *mut RECT as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
    };
    (hr == 0).then(|| r.into())
}

/// The primary screen without the taskbar.
pub fn work_area() -> Rect {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    // SAFETY: SPI_GETWORKAREA writes one RECT.
    unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut RECT as *mut _, 0) };
    r.into()
}

/// `n` cells in a grid as square as it gets, filled row by row: 2 side by side, 3 and 4 in
/// two rows, 5 and 6 in two rows of 3...
pub fn grid(n: usize, area: Rect) -> Vec<Rect> {
    if n == 0 {
        return Vec::new();
    }
    let cols = (1..=n).find(|c| c * c >= n).unwrap_or(n);
    let rows = n.div_ceil(cols);
    let (cols_i, rows_i) = (cols as i32, rows as i32);
    (0..n)
        .map(|k| {
            let (c, r) = ((k % cols) as i32, (k / cols) as i32);
            let x0 = area.x + area.w * c / cols_i;
            let x1 = area.x + area.w * (c + 1) / cols_i;
            let y0 = area.y + area.h * r / rows_i;
            let y1 = area.y + area.h * (r + 1) / rows_i;
            Rect {
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
            }
        })
        .collect()
}

/// Whether the client's window shows exactly over `cell` (give or take 2 pixels).
pub fn is_at(pid: u32, cell: Rect) -> bool {
    let Some(hwnd) = main_window(pid) else {
        return false;
    };
    // SAFETY: plain query on a window handle.
    if unsafe { IsIconic(hwnd) } != 0 {
        return false;
    }
    frame_of(hwnd).or_else(|| rect_of(hwnd)).is_some_and(|f| {
        (f.x - cell.x).abs() <= 2
            && (f.y - cell.y).abs() <= 2
            && (f.w - cell.w).abs() <= 2
            && (f.h - cell.h).abs() <= 2
    })
}

/// Moves the client's window so its visible frame fills `cell`. `false`: it has no window.
pub fn place(pid: u32, cell: Rect) -> bool {
    let Some(hwnd) = main_window(pid) else {
        return false;
    };
    // SAFETY: plain calls on a window handle; a closed window just fails.
    unsafe {
        // Restored without taking the focus from whatever the user is doing.
        if IsIconic(hwnd) != 0 || IsZoomed(hwnd) != 0 {
            // Async: a frozen client never blocks the others; the next poll checks the result.
            ShowWindowAsync(hwnd, SW_SHOWNOACTIVATE);
        }
    }
    // The outer rect is a few pixels larger than what shows; grow by the difference.
    let (l, t, r, b) = match (rect_of(hwnd), frame_of(hwnd)) {
        (Some(o), Some(f)) => (
            f.x - o.x,
            f.y - o.y,
            (o.x + o.w) - (f.x + f.w),
            (o.y + o.h) - (f.y + f.h),
        ),
        _ => (0, 0, 0, 0),
    };
    // SAFETY: async, so a frozen client never blocks the caller.
    unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            cell.x - l,
            cell.y - t,
            cell.w + l + r,
            cell.h + t + b,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        ) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grids_fill_the_area_row_by_row() {
        let area = Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1040,
        };
        assert_eq!(grid(1, area), [area]);
        let two = grid(2, area);
        assert_eq!(
            two[0],
            Rect {
                x: 0,
                y: 0,
                w: 960,
                h: 1040
            }
        );
        assert_eq!(
            two[1],
            Rect {
                x: 960,
                y: 0,
                w: 960,
                h: 1040
            }
        );
        let three = grid(3, area);
        assert_eq!(
            three[2],
            Rect {
                x: 0,
                y: 520,
                w: 960,
                h: 520
            }
        );
        let five = grid(5, area);
        assert_eq!(
            five[3],
            Rect {
                x: 0,
                y: 520,
                w: 640,
                h: 520
            }
        );
        // Cells never overlap and never leave the area, whatever the rounding.
        let odd = Rect {
            x: 7,
            y: 3,
            w: 1001,
            h: 777,
        };
        for n in 1..=12 {
            let cells = grid(n, odd);
            assert_eq!(cells.len(), n);
            for c in &cells {
                assert!(c.x >= odd.x && c.y >= odd.y && c.w > 0 && c.h > 0);
                assert!(c.x + c.w <= odd.x + odd.w && c.y + c.h <= odd.y + odd.h);
            }
        }
        assert_eq!(
            title("Test 2", "1.21.11"),
            "SN \u{b7} Test 2 \u{b7} 1.21.11"
        );
    }
}
