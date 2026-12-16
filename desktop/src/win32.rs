//! Platform helpers: tray-anchored work-area positioning and preferred LAN IPv4 selection.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkArea {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Physical monitor work area paired with that monitor's DPI scale factor (`dpi / 96.0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MonitorWorkArea {
    pub area: WorkArea,
    pub scale: f32,
}

/// Invisible non-client shadow/resize borders between a window's outer `GetWindowRect` and its
/// visible `DWMWA_EXTENDED_FRAME_BOUNDS` rect, in physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameInsets {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl FrameInsets {
    pub const ZERO: Self = Self {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
}

/// Measured or estimated physical outer frame dimensions for anchoring the window cleanly inside a
/// monitor work area.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowFrameMetrics {
    pub outer_w: i32,
    pub outer_h: i32,
    pub insets: FrameInsets,
    pub scale: f32,
}

impl WindowFrameMetrics {
    /// Estimates physical outer dimensions from a logical client size when no live window metrics
    /// have been observed yet.
    pub fn from_logical_client(logical_w: f32, logical_h: f32, scale: f32) -> Self {
        let s = sanitize_scale(scale);
        Self {
            outer_w: (logical_w * s).round().max(1.0) as i32,
            outer_h: (logical_h * s).round().max(1.0) as i32,
            insets: FrameInsets::ZERO,
            scale: s,
        }
    }

    /// Scales previously observed physical outer metrics when opening on a monitor with a
    /// different DPI scale.
    pub fn scaled_to(self, target_scale: f32) -> Self {
        let from = sanitize_scale(self.scale);
        let to = sanitize_scale(target_scale);
        if (from - to).abs() < 0.001 {
            return self;
        }
        let ratio = to / from;
        Self {
            outer_w: (self.outer_w as f32 * ratio).round().max(1.0) as i32,
            outer_h: (self.outer_h as f32 * ratio).round().max(1.0) as i32,
            insets: FrameInsets {
                left: (self.insets.left as f32 * ratio).round().max(0.0) as i32,
                top: (self.insets.top as f32 * ratio).round().max(0.0) as i32,
                right: (self.insets.right as f32 * ratio).round().max(0.0) as i32,
                bottom: (self.insets.bottom as f32 * ratio).round().max(0.0) as i32,
            },
            scale: to,
        }
    }
}

fn sanitize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale >= 1.0 {
        scale
    } else {
        1.0
    }
}

/// Computes the bottom-right window position inside `area` with `margin` px inset,
/// matching `desktop/main.cjs`'s `positionWindow()`.
#[cfg(test)]
pub fn anchor_bottom_right(area: WorkArea, win_w: i32, win_h: i32, margin: i32) -> (i32, i32) {
    anchor_bottom_right_with_insets(
        area,
        WindowFrameMetrics {
            outer_w: win_w,
            outer_h: win_h,
            insets: FrameInsets::ZERO,
            scale: 1.0,
        },
        margin,
    )
}

/// Computes the outer `SetWindowPos` top-left `(x, y)` so the window's **visible** frame sits
/// `margin` physical pixels inside the bottom-right of `area`, clamping the visible top-left to
/// `(area.x, area.y)` if the window exceeds the work area.
pub fn anchor_bottom_right_with_insets(
    area: WorkArea,
    metrics: WindowFrameMetrics,
    margin: i32,
) -> (i32, i32) {
    let inset_left = metrics.insets.left.max(0);
    let inset_top = metrics.insets.top.max(0);
    let inset_right = metrics.insets.right.max(0);
    let inset_bottom = metrics.insets.bottom.max(0);

    // visible_right = x + outer_w - inset_right = area.x + area.width - margin
    // visible_left  = x + inset_left >= area.x
    let x = (area.x + area.width - margin - (metrics.outer_w - inset_right))
        .max(area.x - inset_left);
    // visible_bottom = y + outer_h - inset_bottom = area.y + area.height - margin
    // visible_top    = y + inset_top >= area.y
    let y = (area.y + area.height - margin - (metrics.outer_h - inset_bottom))
        .max(area.y - inset_top);
    (x, y)
}

#[cfg(windows)]
pub fn work_area_for_tray(tray_rect: Option<(f64, f64, f64, f64)>) -> Option<MonitorWorkArea> {
    use windows_sys::Win32::Foundation::{POINT, RECT, S_OK};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
        MonitorFromPoint,
    };
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETWORKAREA, SystemParametersInfoW};

    unsafe {
        let hmon = if let Some((tx, ty, tw, th)) = tray_rect {
            let pt = POINT {
                x: (tx + tw * 0.5).round() as i32,
                y: (ty + th * 0.5).round() as i32,
            };
            MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
        } else {
            MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
        };

        if !hmon.is_null() {
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut info) != 0 {
                let mut dpi_x: u32 = 96;
                let mut dpi_y: u32 = 96;
                let scale = if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y)
                    == S_OK
                    && dpi_x > 0
                {
                    sanitize_scale(dpi_x as f32 / 96.0)
                } else {
                    1.0
                };
                let r = info.rcWork;
                return Some(MonitorWorkArea {
                    area: WorkArea {
                        x: r.left,
                        y: r.top,
                        width: r.right - r.left,
                        height: r.bottom - r.top,
                    },
                    scale,
                });
            }
        }
        let mut r: RECT = std::mem::zeroed();
        if SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            (&mut r as *mut RECT).cast(),
            0,
        ) != 0
        {
            return Some(MonitorWorkArea {
                area: WorkArea {
                    x: r.left,
                    y: r.top,
                    width: r.right - r.left,
                    height: r.bottom - r.top,
                },
                scale: 1.0,
            });
        }
    }
    None
}

#[cfg(not(windows))]
pub fn work_area_for_tray(_tray_rect: Option<(f64, f64, f64, f64)>) -> Option<MonitorWorkArea> {
    None
}

/// Queries the live physical outer dimensions and invisible DWM border insets of `hwnd`.
/// Returns `None` while the window is minimized or maximized so transient bounds never overwrite
/// restored anchoring metrics.
#[cfg(windows)]
pub fn window_frame_metrics(hwnd_raw: isize, fallback_scale: f32) -> Option<WindowFrameMetrics> {
    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic, IsZoomed};

    let hwnd = hwnd_raw as HWND;
    if hwnd.is_null() {
        return None;
    }
    unsafe {
        if IsIconic(hwnd) != 0 || IsZoomed(hwnd) != 0 {
            return None;
        }
        let mut wr: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut wr) == 0 {
            return None;
        }
        let outer_w = wr.right - wr.left;
        let outer_h = wr.bottom - wr.top;
        if outer_w <= 0 || outer_h <= 0 {
            return None;
        }
        let mut dwm: RECT = std::mem::zeroed();
        let hr = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&mut dwm as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        );
        let insets = if hr >= 0 && dwm.right > dwm.left && dwm.bottom > dwm.top {
            let left = (dwm.left - wr.left).max(0);
            let top = (dwm.top - wr.top).max(0);
            let right = (wr.right - dwm.right).max(0);
            let bottom = (wr.bottom - dwm.bottom).max(0);
            if left + right < outer_w && top + bottom < outer_h {
                FrameInsets {
                    left,
                    top,
                    right,
                    bottom,
                }
            } else {
                FrameInsets::ZERO
            }
        } else {
            FrameInsets::ZERO
        };
        let dpi = GetDpiForWindow(hwnd);
        let scale = if dpi > 0 {
            sanitize_scale(dpi as f32 / 96.0)
        } else {
            sanitize_scale(fallback_scale)
        };
        Some(WindowFrameMetrics {
            outer_w,
            outer_h,
            insets,
            scale,
        })
    }
}

#[cfg(not(windows))]
pub fn window_frame_metrics(_hwnd_raw: isize, _fallback_scale: f32) -> Option<WindowFrameMetrics> {
    None
}

/// Moves `hwnd` synchronously without resizing, z-order changes, or activation. Used inside
/// `App::on_window` while the window is still cloaked so it never flashes at an old position.
#[cfg(windows)]
pub fn move_window_now(hwnd_raw: isize, pos: (i32, i32)) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    };

    let hwnd = hwnd_raw as HWND;
    if hwnd.is_null() {
        return;
    }
    unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            pos.0,
            pos.1,
            0,
            0,
            SWP_NOZORDER | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }
}

#[cfg(not(windows))]
pub fn move_window_now(_hwnd_raw: isize, _pos: (i32, i32)) {}

/// Picks the preferred non-virtual IPv4 LAN address for `COUCH_PHONE_HOST`,
/// deprioritizing VPN, Virtual, vEthernet, WSL, and Docker adapters (matching `desktop/main.cjs`).
#[cfg(windows)]
pub fn preferred_phone_host() -> Option<String> {
    use std::net::Ipv4Addr;
    use windows_sys::Win32::Foundation::ERROR_BUFFER_OVERFLOW;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut buf_len: u32 = 16 * 1024;
    let mut buf = vec![0u8; buf_len as usize];

    let rc = unsafe {
        GetAdaptersAddresses(
            AF_INET as u32,
            flags,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut buf_len,
        )
    };
    let rc = if rc == ERROR_BUFFER_OVERFLOW {
        buf.resize(buf_len as usize, 0);
        unsafe {
            GetAdaptersAddresses(
                AF_INET as u32,
                flags,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut buf_len,
            )
        }
    } else {
        rc
    };
    if rc != 0 {
        return None;
    }

    let mut candidates: Vec<(bool, String)> = Vec::new();
    let mut current = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !current.is_null() {
        let adapter = unsafe { &*current };
        // OperStatus == 1 means IfOperStatusUp.
        if adapter.OperStatus == 1 {
            let name = unsafe { wide_ptr_to_string(adapter.FriendlyName) };
            let desc = unsafe { wide_ptr_to_string(adapter.Description) };
            let deprioritized = is_virtual_adapter(&name) || is_virtual_adapter(&desc);
            let mut unicast = adapter.FirstUnicastAddress;
            while !unicast.is_null() {
                let ua = unsafe { &*unicast };
                let sa = ua.Address.lpSockaddr;
                if !sa.is_null() && unsafe { (*sa).sa_family } == AF_INET {
                    let sin = unsafe { &*(sa as *const SOCKADDR_IN) };
                    let bytes = unsafe { sin.sin_addr.S_un.S_addr }.to_ne_bytes();
                    let ip = Ipv4Addr::from(bytes);
                    if !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified() {
                        candidates.push((deprioritized, ip.to_string()));
                    }
                }
                unicast = ua.Next;
            }
        }
        current = adapter.Next;
    }

    candidates.sort_by_key(|(deprioritized, _)| *deprioritized);
    candidates.into_iter().next().map(|(_, ip)| ip)
}

#[cfg(windows)]
unsafe fn wide_ptr_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }
}

#[cfg(not(windows))]
pub fn preferred_phone_host() -> Option<String> {
    None
}

fn is_virtual_adapter(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    ["vpn", "virtual", "vethernet", "wsl", "docker"]
        .iter()
        .any(|needle| lower.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchors_bottom_right_with_margin() {
        let area = WorkArea {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
        };
        assert_eq!(anchor_bottom_right(area, 660, 820, 12), (1248, 208));
        // Clamps to area origin if window exceeds work area.
        let tiny = WorkArea {
            x: 100,
            y: 50,
            width: 500,
            height: 500,
        };
        assert_eq!(anchor_bottom_right(tiny, 660, 820, 12), (100, 50));
    }

    #[test]
    fn anchors_bottom_right_respecting_hidpi_resized_outer_frame_and_insets() {
        let area = WorkArea {
            x: 0,
            y: 0,
            width: 2560,
            height: 1380,
        };
        let insets = FrameInsets {
            left: 8,
            top: 0,
            right: 8,
            bottom: 8,
        };
        let margin = (12.0_f32 * 1.25).round() as i32; // 15 px

        // Default 660x820 logical at 125% (825x1025 client -> 843x1034 outer).
        let default_metrics = WindowFrameMetrics {
            outer_w: 843,
            outer_h: 1034,
            insets,
            scale: 1.25,
        };
        let (x, y) = anchor_bottom_right_with_insets(area, default_metrics, margin);
        assert_eq!((x, y), (1710, 339));
        // Visible frame right & bottom sit exactly `margin` px inside work area,
        // and even the invisible outer border stays inside the monitor bounds.
        assert_eq!(x + default_metrics.outer_w - insets.right, 2560 - margin);
        assert_eq!(y + default_metrics.outer_h - insets.bottom, 1380 - margin);
        assert!(x + default_metrics.outer_w <= 2560);
        assert!(y + default_metrics.outer_h <= 1380);

        // Resized wider window (913x1025 client -> 931x1034 outer) also stays fully inside.
        let resized = WindowFrameMetrics {
            outer_w: 931,
            outer_h: 1034,
            insets,
            scale: 1.25,
        };
        let (rx, ry) = anchor_bottom_right_with_insets(area, resized, margin);
        assert_eq!((rx, ry), (1622, 339));
        assert_eq!(rx + resized.outer_w - insets.right, 2560 - margin);
        assert_eq!(ry + resized.outer_h - insets.bottom, 1380 - margin);
        assert!(rx + resized.outer_w <= 2560);
        assert!(ry + resized.outer_h <= 1380);
    }

    #[test]
    fn anchors_on_offset_and_negative_monitors_and_clamps_visible_origin() {
        let left_monitor = WorkArea {
            x: -1920,
            y: 199,
            width: 1920,
            height: 1032,
        };
        let insets = FrameInsets {
            left: 7,
            top: 0,
            right: 7,
            bottom: 7,
        };
        let metrics = WindowFrameMetrics {
            outer_w: 674,
            outer_h: 827,
            insets,
            scale: 1.0,
        };
        let (x, y) = anchor_bottom_right_with_insets(left_monitor, metrics, 12);
        assert_eq!(x + metrics.outer_w - insets.right, -12);
        assert_eq!(y + metrics.outer_h - insets.bottom, 199 + 1032 - 12);

        // Oversized window clamps visible top-left to work-area origin (outer shifts by -inset).
        let tiny = WorkArea {
            x: 2560,
            y: 200,
            width: 500,
            height: 500,
        };
        let (cx, cy) = anchor_bottom_right_with_insets(tiny, metrics, 12);
        assert_eq!(cx + insets.left, tiny.x);
        assert_eq!(cy + insets.top, tiny.y);
    }

    #[test]
    fn scales_saved_frame_metrics_across_monitor_dpis() {
        let at_125 = WindowFrameMetrics {
            outer_w: 930,
            outer_h: 1035,
            insets: FrameInsets {
                left: 8,
                top: 0,
                right: 8,
                bottom: 8,
            },
            scale: 1.25,
        };
        let at_100 = at_125.scaled_to(1.0);
        assert_eq!(at_100.outer_w, 744);
        assert_eq!(at_100.outer_h, 828);
        assert_eq!(at_100.insets.right, 6);
        assert_eq!(at_100.scale, 1.0);
        // Same scale is a no-op.
        assert_eq!(at_125.scaled_to(1.25), at_125);
    }

    #[test]
    fn detects_virtual_adapters() {
        assert!(is_virtual_adapter("vEthernet (WSL)"));
        assert!(is_virtual_adapter("WireGuard VPN Tunnel"));
        assert!(is_virtual_adapter("DockerNAT"));
        assert!(!is_virtual_adapter("Wi-Fi"));
        assert!(!is_virtual_adapter("Ethernet"));
    }
}
