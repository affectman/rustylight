//! The SDL side of the stream window: the library, its video subsystem and the window itself,
//! placed and sized for the stream.
use super::{display, panel::chord, sdl};
use crate::config::settings::{Display, Playback};
use anyhow::Result;
use rustylight_app::Profile;
use sdl2::{
    Sdl, VideoSubsystem,
    video::{FullscreenType, Window},
};

/// Dropped in this order: the window before the subsystem it belongs to, SDL last.
pub(super) struct Stage {
    pub(super) window: Window,
    pub(super) video: VideoSubsystem,
    pub(super) sdl: Sdl,
    /// Tests only: the window is never shown.
    pub(super) hidden: bool,
}

impl Stage {
    /// Opens the window where the launcher was, with the stream's proportions, instead of a
    /// fixed 1280 × 800 on the primary display. A display without a mode for the stream changes
    /// `settings.display` to borderless; a Mac that does not give the window its Space leaves the
    /// stream in the window. The returned notice says either.
    pub(super) fn open(
        profile: Profile,
        settings: &mut Playback,
        hidden: bool,
    ) -> Result<(Self, Option<&'static str>)> {
        let sdl_context = sdl(sdl2::init())?;
        // SDL reads this hint while initializing Cocoa video. Only the Space mode lets macOS
        // move the fullscreen window to a Space of its own. In the other modes the stream stays
        // in SDL's borderless window on the desktop it was on, and AppKit never installs a
        // full-screen title bar.
        #[cfg(target_os = "macos")]
        let space = settings.display == Display::Space;
        #[cfg(target_os = "macos")]
        anyhow::ensure!(
            sdl2::hint::set_with_priority(
                "SDL_VIDEO_MAC_FULLSCREEN_SPACES",
                if space { "1" } else { "0" },
                &sdl2::hint::Hint::Override
            ),
            "Не удалось настроить полноэкранный режим SDL"
        );
        let video = sdl(sdl_context.video())?;
        // SDL keeps the display awake by default, so "off" has to allow the screen saver.
        if settings.keep_display_awake {
            video.disable_screen_saver();
        } else {
            video.enable_screen_saver();
        }
        sdl2::hint::set(
            "SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS",
            if settings.gamepad_unfocused { "1" } else { "0" },
        );
        let display = display::pointer_display(&video);
        let place = display::window_rect(&video, display, (profile.width, profile.height));
        let mut builder = video.window(
            &crate::tr(&format!(
                "Rustylight · {} — сочетания · {} — отключиться",
                chord('H'),
                chord('Q')
            )),
            place.width(),
            place.height(),
        );
        builder
            .allow_highdpi()
            .resizable()
            .position(place.x(), place.y());
        #[cfg(target_os = "macos")]
        builder.metal_view();
        #[cfg(target_os = "linux")]
        {
            crate::media::video::prepare(&video);
            builder.opengl();
        }
        if hidden {
            builder.hidden();
        }
        let mut window = builder.build()?;
        #[cfg(target_os = "macos")]
        crate::media::video::prepare_window(&window, space)?;
        let mut notice = None;
        if settings.display == Display::Fullscreen {
            // True fullscreen switches the display to the stream's size; without such a mode it
            // stays borderless instead of falling back to the mode closest to the window size.
            match display::fullscreen_mode(
                &video,
                display,
                (profile.width, profile.height),
                profile.fps,
            ) {
                Some(mode) => sdl(display::set_fullscreen_mode(&mut window, mode))?,
                None => {
                    settings.display = Display::Borderless;
                    notice = Some(
                        "Экран не поддерживает режим потока: полный экран без смены разрешения.",
                    );
                }
            }
        }
        if !hidden {
            let entered = window.set_fullscreen(match settings.display {
                Display::Windowed => FullscreenType::Off,
                // With Spaces allowed, SDL asks macOS for the window's own Space.
                Display::Borderless | Display::Space => FullscreenType::Desktop,
                Display::Fullscreen => FullscreenType::True,
            });
            match entered {
                // The stream is worth more than its window mode: it goes on in the window.
                Err(error) if settings.display == Display::Space => {
                    eprintln!("The window did not enter a Space of its own: {error}");
                    notice =
                        Some("macOS не перевела окно в полноэкранный режим: поток открыт в окне.");
                }
                entered => sdl(entered)?,
            }
        }
        #[cfg(target_os = "macos")]
        eprintln!(
            "Stream window opened in the {:?} mode: SDL has {:?}; {}",
            settings.display,
            window.fullscreen_state(),
            crate::media::video::window_state(&window)
        );
        Ok((
            Self {
                window,
                video,
                sdl: sdl_context,
                hidden,
            },
            notice,
        ))
    }
}
