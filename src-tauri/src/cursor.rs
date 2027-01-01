//! xcap frames carry no cursor, so it is drawn on afterwards.

use image::RgbaImage;
use std::sync::Arc;

pub struct Sprite {
    pub image: RgbaImage,
    pub hotspot: (i32, i32),
}

pub struct Pointer {
    pub position: (i32, i32),
    pub sprite: Arc<Sprite>,
}

const ARROW: [&str; 19] = [
    "X           ",
    "XX          ",
    "X.X         ",
    "X..X        ",
    "X...X       ",
    "X....X      ",
    "X.....X     ",
    "X......X    ",
    "X.......X   ",
    "X........X  ",
    "X.........X ",
    "X......XXXXX",
    "X...X..X    ",
    "X..XX..X    ",
    "X.X  X..X   ",
    "XX   X..X   ",
    "X     X..X  ",
    "      X..X  ",
    "       XX   ",
];

pub fn arrow_sprite() -> Sprite {
    let mut image = RgbaImage::new(ARROW[0].len() as u32, ARROW.len() as u32);
    for (y, row) in ARROW.iter().enumerate() {
        for (x, c) in row.chars().enumerate() {
            let pixel = match c {
                'X' => [0, 0, 0, 255],
                '.' => [255, 255, 255, 255],
                _ => [0, 0, 0, 0],
            };
            image.put_pixel(x as u32, y as u32, image::Rgba(pixel));
        }
    }
    Sprite {
        image,
        hotspot: (0, 0),
    }
}

pub fn map_point(
    position: (i32, i32),
    bounds: (i32, i32, u32, u32),
    frame: (u32, u32),
) -> Option<((f64, f64), f64)> {
    let (x, y, width, height) = bounds;
    if width == 0 || height == 0 {
        return None;
    }
    let (dx, dy) = (position.0 as i64 - x as i64, position.1 as i64 - y as i64);
    if dx < 0 || dy < 0 || dx >= width as i64 || dy >= height as i64 {
        return None;
    }
    let sx = frame.0 as f64 / width as f64;
    let sy = frame.1 as f64 / height as f64;
    Some(((dx as f64 * sx, dy as f64 * sy), sx.min(sy)))
}

pub fn blend(frame: &mut RgbaImage, sprite: &Sprite, at: (f64, f64), scale: f64) {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let (sw, sh) = sprite.image.dimensions();
    let out_w = ((sw as f64 * scale).round() as i64).max(1);
    let out_h = ((sh as f64 * scale).round() as i64).max(1);
    let left = (at.0 - sprite.hotspot.0 as f64 * scale).round() as i64;
    let top = (at.1 - sprite.hotspot.1 as f64 * scale).round() as i64;
    let (fw, fh) = (frame.width() as i64, frame.height() as i64);

    for oy in 0..out_h {
        let ty = top + oy;
        if ty < 0 || ty >= fh {
            continue;
        }
        let sy = ((oy as f64 / scale) as u32).min(sh - 1);
        for ox in 0..out_w {
            let tx = left + ox;
            if tx < 0 || tx >= fw {
                continue;
            }
            let sx = ((ox as f64 / scale) as u32).min(sw - 1);
            let src = sprite.image.get_pixel(sx, sy).0;
            let alpha = src[3] as u32;
            if alpha == 0 {
                continue;
            }
            let dst = frame.get_pixel_mut(tx as u32, ty as u32);
            for (out, &value) in dst.0.iter_mut().zip(&src).take(3) {
                *out = ((value as u32 * alpha + *out as u32 * (255 - alpha) + 127) / 255) as u8;
            }
            dst.0[3] = 255;
        }
    }
}

pub fn draw(frame: &mut RgbaImage, pointer: &Pointer, bounds: (i32, i32, u32, u32)) {
    if let Some((at, scale)) = map_point(pointer.position, bounds, frame.dimensions()) {
        blend(frame, &pointer.sprite, at, scale);
    }
}

#[cfg(target_os = "windows")]
pub struct Sampler {
    cache: std::collections::HashMap<usize, Option<Arc<Sprite>>>,
    fallback: Arc<Sprite>,
}

#[cfg(target_os = "windows")]
impl Sampler {
    pub fn new() -> Self {
        Sampler {
            cache: std::collections::HashMap::new(),
            fallback: Arc::new(arrow_sprite()),
        }
    }

    /// Position in physical pixels, matching xcap's bounds on Windows.
    pub fn sample(&mut self) -> Option<Pointer> {
        use windows::Win32::UI::WindowsAndMessaging::{GetCursorInfo, CURSORINFO, CURSOR_SHOWING};

        let mut info = CURSORINFO {
            cbSize: std::mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        unsafe { GetCursorInfo(&mut info) }.ok()?;
        if info.flags.0 & CURSOR_SHOWING.0 == 0 || info.hCursor.is_invalid() {
            return None;
        }
        let key = info.hCursor.0 as usize;
        let sprite = self
            .cache
            .entry(key)
            .or_insert_with(|| render_cursor(info.hCursor).map(Arc::new))
            .clone()
            .unwrap_or_else(|| self.fallback.clone());
        Some(Pointer {
            position: (info.ptScreenPos.x, info.ptScreenPos.y),
            sprite,
        })
    }
}

/// Rendering on black and on white, rather than reading the masks, handles
/// colour and monochrome cursors alike.
#[cfg(target_os = "windows")]
fn render_cursor(cursor: windows::Win32::UI::WindowsAndMessaging::HCURSOR) -> Option<Sprite> {
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetObjectW, SelectObject,
        BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DrawIconEx, GetIconInfo, DI_NORMAL, HICON, ICONINFO,
    };

    let icon = HICON(cursor.0);
    let mut info = ICONINFO::default();
    unsafe { GetIconInfo(icon, &mut info) }.ok()?;

    let measure = |bitmap: HGDIOBJ| {
        let mut bm = BITMAP::default();
        let read = unsafe {
            GetObjectW(
                bitmap,
                std::mem::size_of::<BITMAP>() as i32,
                Some(&mut bm as *mut BITMAP as *mut _),
            )
        };
        (read != 0).then_some((bm.bmWidth, bm.bmHeight))
    };
    let size = if !info.hbmColor.is_invalid() {
        measure(info.hbmColor.into())
    } else {
        // A monochrome cursor stacks its AND and XOR masks in one bitmap.
        measure(info.hbmMask.into()).map(|(w, h)| (w, h / 2))
    };
    unsafe {
        if !info.hbmColor.is_invalid() {
            let _ = DeleteObject(info.hbmColor.into());
        }
        if !info.hbmMask.is_invalid() {
            let _ = DeleteObject(info.hbmMask.into());
        }
    }
    let (width, height) = size.filter(|&(w, h)| w > 0 && h > 0 && w <= 256 && h <= 256)?;

    let header = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let len = (width * height * 4) as usize;

    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(Some(dc), &header, DIB_RGB_COLORS, &mut bits, None, 0)
        else {
            let _ = DeleteDC(dc);
            return None;
        };
        let previous = SelectObject(dc, dib.into());
        let pixels = std::slice::from_raw_parts_mut(bits as *mut u8, len);

        let mut passes = [vec![0u8; len], vec![0u8; len]];
        let mut ok = true;
        for (fill, pass) in [0u8, 255u8].into_iter().zip(passes.iter_mut()) {
            pixels.fill(fill);
            if DrawIconEx(dc, 0, 0, icon, width, height, 0, None, DI_NORMAL).is_err() {
                ok = false;
                break;
            }
            pass.copy_from_slice(pixels);
        }

        SelectObject(dc, previous);
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(dc);
        if !ok {
            return None;
        }

        let [on_black, on_white] = passes;
        let mut image = RgbaImage::new(width as u32, height as u32);
        for (i, pixel) in image.pixels_mut().enumerate() {
            let o = i * 4;
            let mut rgb = [0u8; 3];
            let mut alpha = 0u32;
            for c in 0..3 {
                // GDI writes BGR; inverted pixels come out brighter on black,
                // so they clamp to opaque.
                let black = on_black[o + 2 - c] as i32;
                let white = on_white[o + 2 - c] as i32;
                let a = (255 - (white - black)).clamp(0, 255) as u32;
                alpha = alpha.max(a);
                rgb[c] = black as u8;
            }
            for value in &mut rgb {
                if let Some(unpremultiplied) = (*value as u32 * 255).checked_div(alpha) {
                    *value = unpremultiplied.min(255) as u8;
                }
            }
            *pixel = image::Rgba([rgb[0], rgb[1], rgb[2], alpha as u8]);
        }
        Some(Sprite {
            image,
            hotspot: (info.xHotspot as i32, info.yHotspot as i32),
        })
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub struct Sampler {
    #[cfg(target_os = "linux")]
    device: Option<device_query::DeviceState>,
    sprite: Arc<Sprite>,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Sampler {
    pub fn new() -> Self {
        Sampler {
            // None without an X display, such as a pure Wayland session.
            #[cfg(target_os = "linux")]
            device: device_query::DeviceState::checked_new(),
            sprite: Arc::new(arrow_sprite()),
        }
    }

    /// Position in the desktop units xcap reports: points on macOS, pixels on
    /// X11.
    pub fn sample(&mut self) -> Option<Pointer> {
        Some(Pointer {
            position: self.position()?,
            sprite: self.sprite.clone(),
        })
    }

    #[cfg(target_os = "linux")]
    fn position(&self) -> Option<(i32, i32)> {
        use device_query::DeviceQuery;
        Some(self.device.as_ref()?.get_mouse().coords)
    }

    #[cfg(target_os = "macos")]
    fn position(&self) -> Option<(i32, i32)> {
        mac::pointer_location()
    }
}

/// Reading the pointer through a null event needs no Accessibility permission.
#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;

    #[repr(C)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventCreate(source: *const c_void) -> *mut c_void;
        fn CGEventGetLocation(event: *mut c_void) -> CGPoint;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    /// Global position in points, origin at the top left of the main display.
    pub fn pointer_location() -> Option<(i32, i32)> {
        unsafe {
            let event = CGEventCreate(std::ptr::null());
            if event.is_null() {
                return None;
            }
            let point = CGEventGetLocation(event);
            CFRelease(event);
            Some((point.x.floor() as i32, point.y.floor() as i32))
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub struct Sampler;

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
impl Sampler {
    pub fn new() -> Self {
        Sampler
    }

    pub fn sample(&mut self) -> Option<Pointer> {
        None
    }
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dot(color: [u8; 4]) -> Sprite {
        Sprite {
            image: RgbaImage::from_pixel(2, 2, image::Rgba(color)),
            hotspot: (0, 0),
        }
    }

    #[test]
    fn maps_a_monitor_origin_into_the_frame() {
        let mapped = map_point((1930, 20), (1920, 0, 1920, 1080), (1920, 1080));
        assert_eq!(mapped, Some(((10.0, 20.0), 1.0)));
    }

    #[test]
    fn scales_logical_units_into_hidpi_pixels() {
        let mapped = map_point((-100, 50), (-200, 0, 1440, 900), (2880, 1800));
        assert_eq!(mapped, Some(((200.0, 100.0), 2.0)));
    }

    #[test]
    fn skips_a_pointer_outside_the_target() {
        let bounds = (100, 100, 800, 600);
        for position in [(99, 300), (300, 99), (900, 300), (300, 700)] {
            assert_eq!(
                map_point(position, bounds, (800, 600)),
                None,
                "{position:?}"
            );
        }
    }

    #[test]
    fn blends_by_alpha_and_ignores_transparent_pixels() {
        let mut frame = RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 0, 255]));
        blend(&mut frame, &dot([255, 255, 255, 128]), (1.0, 1.0), 1.0);
        assert_eq!(frame.get_pixel(1, 1).0, [128, 128, 128, 255]);
        assert_eq!(frame.get_pixel(2, 2).0, [128, 128, 128, 255]);
        assert_eq!(frame.get_pixel(0, 0).0, [0, 0, 0, 255]);
        assert_eq!(frame.get_pixel(3, 3).0, [0, 0, 0, 255]);

        blend(&mut frame, &dot([255, 0, 0, 0]), (0.0, 0.0), 1.0);
        assert_eq!(frame.get_pixel(0, 0).0, [0, 0, 0, 255]);
    }

    #[test]
    fn offsets_by_the_hotspot_and_clips_at_the_edges() {
        let mut frame = RgbaImage::from_pixel(3, 3, image::Rgba([0, 0, 0, 255]));
        let sprite = Sprite {
            hotspot: (1, 1),
            ..dot([255, 255, 255, 255])
        };
        blend(&mut frame, &sprite, (0.0, 0.0), 1.0);
        assert_eq!(frame.get_pixel(0, 0).0, [255, 255, 255, 255]);
        assert_eq!(frame.get_pixel(1, 1).0, [0, 0, 0, 255]);
    }

    #[test]
    fn scales_the_sprite_with_the_frame() {
        let mut frame = RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 0, 255]));
        blend(&mut frame, &dot([255, 255, 255, 255]), (2.0, 2.0), 2.0);
        assert_eq!(frame.get_pixel(5, 5).0, [255, 255, 255, 255]);
        assert_eq!(frame.get_pixel(6, 6).0, [0, 0, 0, 255]);
    }

    #[test]
    fn draw_leaves_the_frame_alone_when_the_pointer_is_elsewhere() {
        let mut frame = RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 0, 255]));
        let pointer = Pointer {
            position: (50, 50),
            sprite: Arc::new(dot([255, 255, 255, 255])),
        };
        draw(&mut frame, &pointer, (0, 0, 4, 4));
        assert!(frame.pixels().all(|p| p.0 == [0, 0, 0, 255]));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn renders_the_system_arrow_with_transparency() {
        use windows::Win32::UI::WindowsAndMessaging::{LoadCursorW, IDC_ARROW};
        let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.expect("system arrow");
        let sprite = render_cursor(cursor).expect("rendered arrow");
        let alphas: Vec<u8> = sprite.image.pixels().map(|p| p.0[3]).collect();
        assert!(alphas.contains(&255));
        assert!(alphas.contains(&0));
        assert!(sprite.hotspot.0 < sprite.image.width() as i32);
    }

    #[test]
    fn the_arrow_has_its_tip_on_the_hotspot() {
        let arrow = arrow_sprite();
        assert_eq!(arrow.hotspot, (0, 0));
        assert_eq!(arrow.image.get_pixel(0, 0).0[3], 255);
        assert_eq!(arrow.image.get_pixel(11, 0).0[3], 0);
    }
}
