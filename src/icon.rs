//! The app icon: in-app logo and window icon.
//!
//! The logo is embedded as raw 256x256 RGBA (see `assets/make-icons.sh`) so no
//! image decoder is needed, and scaled down here to the exact pixel size it is
//! shown at.

const SIDE: usize = 256;
static RGBA: &[u8; SIDE * SIDE * 4] = include_bytes!("../assets/icon-256.rgba");

/// The icon as straight-alpha RGBA, `side` x `side` pixels (area-averaged).
pub fn rgba(side: usize) -> Vec<u8> {
    let side = side.max(1);
    let scale = SIDE as f32 / side as f32;
    let mut out = vec![0u8; side * side * 4];
    for dy in 0..side {
        let (y0, y1) = (dy as f32 * scale, (dy + 1) as f32 * scale);
        for dx in 0..side {
            let (x0, x1) = (dx as f32 * scale, (dx + 1) as f32 * scale);
            // Weighted sum in premultiplied form so transparent pixels don't darken edges.
            let mut sum = [0f32; 4];
            let mut total = 0f32;
            for sy in y0 as usize..(y1.ceil() as usize).min(SIDE) {
                let wy = y1.min(sy as f32 + 1.0) - y0.max(sy as f32);
                for sx in x0 as usize..(x1.ceil() as usize).min(SIDE) {
                    let w = wy * (x1.min(sx as f32 + 1.0) - x0.max(sx as f32));
                    let p = &RGBA[(sy * SIDE + sx) * 4..][..4];
                    let a = p[3] as f32 * w;
                    sum[0] += p[0] as f32 * a;
                    sum[1] += p[1] as f32 * a;
                    sum[2] += p[2] as f32 * a;
                    sum[3] += a;
                    total += w;
                }
            }
            if sum[3] > 0.0 {
                let px = &mut out[(dy * side + dx) * 4..][..4];
                px[0] = (sum[0] / sum[3]).round() as u8;
                px[1] = (sum[1] / sum[3]).round() as u8;
                px[2] = (sum[2] / sum[3]).round() as u8;
                px[3] = (sum[3] / total).round() as u8;
            }
        }
    }
    out
}

/// Icon for the title bar and taskbar. On Windows it comes from the icon
/// resource embedded in the .exe (all sizes); on Linux it's used by X11
/// (Wayland compositors take it from the .desktop file instead).
pub fn window_icon() -> Option<winit::window::Icon> {
    #[cfg(windows)]
    {
        use winit::platform::windows::IconExtWindows;
        if let Ok(icon) = winit::window::Icon::from_resource(1, None) {
            return Some(icon);
        }
    }
    winit::window::Icon::from_rgba(rgba(128), 128, 128).ok()
}
