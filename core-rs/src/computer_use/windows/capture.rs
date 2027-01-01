//! 窗口截图（`specs/072-computer-use/spec.md` FR-004）：
//! `PrintWindow`（PW_RENDERFULLCONTENT）→ 32bpp DIB → 裁掉不可见缩放边框 →
//! 最长边限制 1280（不放大）→ PNG。

use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits,
    GetWindowDC, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    SRCCOPY,
};
use windows_sys::Win32::Storage::Xps::PrintWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowRect, PW_RENDERFULLCONTENT};

use super::super::backend::Rect;
use super::super::error::{self, ToolError};
use super::super::png;

/// 窗口的可见边界（DWM 扩展帧，裁掉不可见缩放边框）；取不到时退回 GetWindowRect
pub fn visible_window_bounds(hwnd: HWND) -> Option<Rect> {
    unsafe {
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let dwm_ok = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            &mut rect as *mut RECT as *mut std::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        );
        if dwm_ok < 0 {
            if GetWindowRect(hwnd, &mut rect) == 0 {
                return None;
            }
        }
        let width = (rect.right - rect.left) as f64;
        let height = (rect.bottom - rect.top) as f64;
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        Some(Rect {
            x: rect.left as f64,
            y: rect.top as f64,
            width,
            height,
        })
    }
}

/// 截取指定窗口：裁掉不可见缩放边框，最长边不超过 `max_edge`（不放大），返回 PNG 字节
pub fn capture_window(hwnd: HWND, max_edge: u32) -> Result<(Vec<u8>, u32, u32), ToolError> {
    unsafe {
        let mut window_rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetWindowRect(hwnd, &mut window_rect) == 0 {
            return Err(ToolError::new(
                error::WINDOW_NOT_FOUND,
                "GetWindowRect failed; the window may have been closed",
            ));
        }
        let mut visible_rect = window_rect;
        let dwm_ok = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            &mut visible_rect as *mut RECT as *mut std::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        );
        if dwm_ok < 0 {
            visible_rect = window_rect;
        }
        let full_width = (window_rect.right - window_rect.left).max(1);
        let full_height = (window_rect.bottom - window_rect.top).max(1);

        let screen_dc = GetWindowDC(hwnd);
        if screen_dc.is_null() {
            return Err(ToolError::new(
                error::UNSUPPORTED_METHOD,
                "GetWindowDC failed for this window",
            ));
        }
        let memory_dc = CreateCompatibleDC(screen_dc);
        if memory_dc.is_null() {
            ReleaseDC(hwnd, screen_dc);
            return Err(ToolError::new(
                error::UNSUPPORTED_METHOD,
                "CreateCompatibleDC failed",
            ));
        }
        let bitmap = CreateCompatibleBitmap(screen_dc, full_width, full_height);
        if bitmap.is_null() {
            DeleteDC(memory_dc);
            ReleaseDC(hwnd, screen_dc);
            return Err(ToolError::new(
                error::UNSUPPORTED_METHOD,
                "CreateCompatibleBitmap failed",
            ));
        }
        let previous = SelectObject(memory_dc, bitmap);
        let printed = PrintWindow(hwnd, memory_dc, PW_RENDERFULLCONTENT);
        if printed == 0 {
            BitBlt(
                memory_dc,
                0,
                0,
                full_width,
                full_height,
                screen_dc,
                0,
                0,
                SRCCOPY,
            );
        }
        SelectObject(memory_dc, previous);

        let mut info = BITMAPINFO::default();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: full_width,
            biHeight: -full_height, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let mut buffer = vec![0u8; (full_width as usize) * (full_height as usize) * 4];
        let rows = GetDIBits(
            memory_dc,
            bitmap,
            0,
            full_height as u32,
            buffer.as_mut_ptr() as *mut std::ffi::c_void,
            &mut info,
            DIB_RGB_COLORS,
        );
        DeleteObject(bitmap as _);
        DeleteDC(memory_dc);
        ReleaseDC(hwnd, screen_dc);
        if rows == 0 {
            return Err(ToolError::new(
                error::UNSUPPORTED_METHOD,
                "GetDIBits failed for the window bitmap",
            ));
        }

        // 裁掉不可见缩放边框
        let crop_left = (visible_rect.left - window_rect.left).clamp(0, full_width - 1);
        let crop_top = (visible_rect.top - window_rect.top).clamp(0, full_height - 1);
        let crop_width = (visible_rect.right - visible_rect.left).clamp(1, full_width - crop_left);
        let crop_height = (visible_rect.bottom - visible_rect.top).clamp(1, full_height - crop_top);

        let mut rgb = Vec::with_capacity((crop_width as usize) * (crop_height as usize) * 3);
        for y in 0..crop_height {
            for x in 0..crop_width {
                let sx = crop_left + x;
                let sy = crop_top + y;
                let offset = ((sy as usize) * (full_width as usize) + sx as usize) * 4;
                // BGRA -> RGB
                rgb.push(buffer[offset + 2]);
                rgb.push(buffer[offset + 1]);
                rgb.push(buffer[offset]);
            }
        }

        let (out_width, out_height) =
            png::scale_dimensions(crop_width as u32, crop_height as u32, max_edge);
        let rgb = if out_width as i32 != crop_width || out_height as i32 != crop_height {
            scale_rgb(
                &rgb,
                crop_width as u32,
                crop_height as u32,
                out_width,
                out_height,
            )
        } else {
            rgb
        };
        let bytes = png::encode_png_rgb(out_width, out_height, &rgb);
        Ok((bytes, out_width, out_height))
    }
}

fn scale_rgb(
    src: &[u8],
    src_width: u32,
    src_height: u32,
    dst_width: u32,
    dst_height: u32,
) -> Vec<u8> {
    let mut dst = Vec::with_capacity((dst_width as usize) * (dst_height as usize) * 3);
    for y in 0..dst_height {
        let sy = ((y as u64 * src_height as u64) / dst_height.max(1) as u64) as u32;
        for x in 0..dst_width {
            let sx = ((x as u64 * src_width as u64) / dst_width.max(1) as u64) as u32;
            let offset = ((sy as usize) * (src_width as usize) + sx as usize) * 3;
            dst.push(src[offset]);
            dst.push(src[offset + 1]);
            dst.push(src[offset + 2]);
        }
    }
    dst
}
