//! Platform helpers: tray-anchored work-area positioning and preferred LAN IPv4 selection.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkArea {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Computes the bottom-right window position inside `area` with `margin` px inset,
/// matching `desktop/main.cjs`'s `positionWindow()`.
pub fn anchor_bottom_right(area: WorkArea, win_w: i32, win_h: i32, margin: i32) -> (i32, i32) {
    let x = (area.x + area.width - win_w - margin).max(area.x);
    let y = (area.y + area.height - win_h - margin).max(area.y);
    (x, y)
}

#[cfg(windows)]
pub fn work_area_for_tray(tray_rect: Option<(f64, f64, f64, f64)>) -> Option<WorkArea> {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETWORKAREA, SystemParametersInfoW};

    unsafe {
        if let Some((tx, ty, tw, th)) = tray_rect {
            let pt = POINT {
                x: (tx + tw * 0.5).round() as i32,
                y: (ty + th * 0.5).round() as i32,
            };
            let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            if !hmon.is_null() {
                let mut info: MONITORINFO = std::mem::zeroed();
                info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                if GetMonitorInfoW(hmon, &mut info) != 0 {
                    let r = info.rcWork;
                    return Some(WorkArea {
                        x: r.left,
                        y: r.top,
                        width: r.right - r.left,
                        height: r.bottom - r.top,
                    });
                }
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
            return Some(WorkArea {
                x: r.left,
                y: r.top,
                width: r.right - r.left,
                height: r.bottom - r.top,
            });
        }
    }
    None
}

#[cfg(not(windows))]
pub fn work_area_for_tray(_tray_rect: Option<(f64, f64, f64, f64)>) -> Option<WorkArea> {
    None
}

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
    fn detects_virtual_adapters() {
        assert!(is_virtual_adapter("vEthernet (WSL)"));
        assert!(is_virtual_adapter("WireGuard VPN Tunnel"));
        assert!(is_virtual_adapter("DockerNAT"));
        assert!(!is_virtual_adapter("Wi-Fi"));
        assert!(!is_virtual_adapter("Ethernet"));
    }
}
