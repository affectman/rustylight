//! Where the stream window opens and which display mode true fullscreen switches to.
use sdl2::{
    VideoSubsystem,
    rect::Rect,
    video::{DisplayMode, Window},
};

/// The display under the mouse pointer. The launcher the user just started the stream from is
/// there, which `SDL_WINDOWPOS_CENTERED` (always the primary display) ignores.
pub fn pointer_display(video: &VideoSubsystem) -> i32 {
    let (mut x, mut y) = (0, 0);
    // SAFETY: Reads the global pointer position into two local integers; SDL video is initialized.
    unsafe {
        sdl2::sys::SDL_GetGlobalMouseState(&mut x, &mut y);
    }
    let count = video.num_video_displays().unwrap_or(1);
    (0..count)
        .find(|&index| {
            video
                .display_bounds(index)
                .is_ok_and(|bounds| bounds.contains_point((x, y)))
        })
        .unwrap_or(0)
}

/// A window with the stream's aspect ratio, at most the stream's size and 80 % of the display's
/// usable area, centered on that display.
pub fn window_rect(video: &VideoSubsystem, display: i32, stream: (u32, u32)) -> Rect {
    let area = video
        .display_usable_bounds(display)
        .or_else(|_| video.display_bounds(display))
        .unwrap_or_else(|_| Rect::new(0, 0, 1280, 800));
    fit(area, stream)
}

fn fit(area: Rect, (width, height): (u32, u32)) -> Rect {
    let width = width.max(1);
    let height = height.max(1);
    let scale = (f64::from(area.width()) * 0.8 / f64::from(width))
        .min(f64::from(area.height()) * 0.8 / f64::from(height))
        .min(1.0);
    let w = ((f64::from(width) * scale) as u32).max(320) & !1;
    let h = ((f64::from(height) * scale) as u32).max(200) & !1;
    let x = area.x() + (i32::try_from(area.width()).unwrap_or(0) - w as i32) / 2;
    let y = area.y() + (i32::try_from(area.height()).unwrap_or(0) - h as i32) / 2;
    Rect::new(x, y, w, h)
}

/// The display mode true fullscreen uses: the stream's size at the refresh rate closest to its
/// frame rate, preferring rates that are not lower. Without one, SDL would pick the mode closest
/// to the window size, which switched a 4K monitor to about 1280 × 800.
pub fn fullscreen_mode(
    video: &VideoSubsystem,
    display: i32,
    stream: (u32, u32),
    fps: u32,
) -> Option<DisplayMode> {
    let count = video.num_display_modes(display).ok()?;
    let modes: Vec<_> = (0..count)
        .filter_map(|index| video.display_mode(display, index).ok())
        .collect();
    closest_mode(&modes, stream, fps)
}

fn closest_mode(
    modes: &[DisplayMode],
    (width, height): (u32, u32),
    fps: u32,
) -> Option<DisplayMode> {
    let fps = i64::from(fps);
    modes
        .iter()
        .filter(|mode| u32::try_from(mode.w) == Ok(width) && u32::try_from(mode.h) == Ok(height))
        .min_by_key(|mode| {
            let rate = i64::from(mode.refresh_rate);
            (rate < fps, (rate - fps).abs())
        })
        .copied()
}

/// Sets the mode true fullscreen switches the display to. `Window::set_display_mode` of sdl2 0.39
/// gives SDL a pointer to a temporary that is already gone: a release build asked for a size left
/// on the stack, SDL found no such mode and the stream stayed in a window.
pub fn set_fullscreen_mode(window: &mut Window, mode: DisplayMode) -> Result<(), String> {
    let mode = mode.to_ll();
    // SAFETY: `window` is a live SDL window, and SDL copies the mode before the call returns.
    if unsafe { sdl2::sys::SDL_SetWindowDisplayMode(window.raw(), &mode) } < 0 {
        return Err(sdl2::get_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdl2::pixels::PixelFormatEnum;

    fn mode(w: i32, h: i32, refresh_rate: i32) -> DisplayMode {
        DisplayMode::new(PixelFormatEnum::RGB888, w, h, refresh_rate)
    }

    #[test]
    fn fullscreen_uses_the_stream_size_and_the_nearest_rate_not_below_it() {
        let modes = [
            mode(3840, 2160, 60),
            mode(2560, 1440, 144),
            mode(2560, 1440, 60),
            mode(2560, 1440, 120),
            mode(1920, 1080, 120),
        ];
        assert_eq!(
            closest_mode(&modes, (2560, 1440), 120).map(|m| m.refresh_rate),
            Some(120)
        );
        assert_eq!(
            closest_mode(&modes, (2560, 1440), 100).map(|m| m.refresh_rate),
            Some(120)
        );
        assert_eq!(
            closest_mode(&modes, (1920, 1080), 60).map(|m| m.refresh_rate),
            Some(120)
        );
        assert!(closest_mode(&modes, (1280, 800), 60).is_none());
    }

    #[test]
    fn the_window_keeps_the_stream_aspect_on_the_chosen_display() {
        // A 4K stream on a 1920 × 1040 usable area to the right of the primary display.
        let window = fit(Rect::new(1920, 0, 1920, 1040), (3840, 2160));
        assert_eq!((window.width(), window.height()), (1478, 832));
        assert!(window.x() >= 1920 && window.right() <= 3840);
        // A small stream is not enlarged.
        let small = fit(Rect::new(0, 0, 2560, 1400), (1280, 720));
        assert_eq!((small.width(), small.height()), (1280, 720));
        assert_eq!(small.x(), 640);
    }
}
