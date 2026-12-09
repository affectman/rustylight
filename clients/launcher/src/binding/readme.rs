//! The README picture of the home wall: the real launcher, drawn by Slint's software renderer
//! from sample data, in English. The sample computers carry open-source games and no cover art,
//! so the tiles show the launcher's own two-tone placeholders.
//!
//! cargo test -p rustylight-launcher readme_home -- --ignored --exact binding::readme::readme_home
//!
//! writes target/readme/launcher-home.png; scripts/readme-hero.py frames it for the README.
use super::*;
use crate::launcher::tests::{StubFront, info, launcher};
use rustylight_app::{App, HostStatus, Info, Profile};
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{Platform, WindowAdapter};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 900;
const SCALE: f32 = 2.0;

struct Offscreen(Rc<MinimalSoftwareWindow>);

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

fn computer(address: &str, name: &str) -> Info {
    Info {
        name: name.into(),
        ..info(address, true)
    }
}

fn apps(titles: &[&str]) -> Vec<App> {
    titles
        .iter()
        .enumerate()
        .map(|(index, title)| App {
            id: index as i32 + 1,
            title: (*title).into(),
        })
        .collect()
}

/// Two paired computers online and the last session at the front.
fn sample(launcher: &mut Launcher) {
    let english = Language::from_code("en").expect("the English catalog is embedded");
    launcher.edit_settings(|front| {
        let front = front.any().downcast_mut::<StubFront>().unwrap();
        front.language = english;
        // The desktop front's line for the "Game 120" preset.
        front.subtitle = Some("2560 × 1600 · 120 Hz · 62 Mbps · HEVC".into());
    });
    let hosts = [
        (
            computer("192.168.1.120:47989", "Gaming PC"),
            apps(&[
                "Desktop",
                "SuperTuxKart",
                "0 A.D.",
                "Xonotic",
                "Veloren",
                "OpenTTD",
            ]),
        ),
        (
            computer("192.168.1.42:47989", "MacBook Pro"),
            apps(&["Desktop"]),
        ),
    ];
    for (info, _) in &hosts {
        launcher
            .hosts
            .saved
            .push((info.name.clone(), info.address.clone()));
    }
    launcher.receive(Update::Statuses(Ok(hosts
        .iter()
        .map(|(info, _)| HostStatus {
            name: info.name.clone(),
            address: info.address.clone(),
            info: Some(info.clone()),
            error: None,
        })
        .collect())));
    for (info, apps) in hosts {
        launcher.receive(Update::Catalog(info.address.clone(), Ok((info, apps))));
    }
    launcher.hosts.last = Some(("192.168.1.120:47989".into(), 2, Profile::default()));
}

#[test]
#[ignore = "writes the README picture; run it on purpose"]
fn readme_home() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen(window.clone())))
        .expect("run this test on its own: another test installed a platform");
    window.dispatch_event(WindowEvent::ScaleFactorChanged {
        scale_factor: SCALE,
    });
    let (width, height) = (
        (WIDTH as f32 * SCALE) as u32,
        (HEIGHT as f32 * SCALE) as u32,
    );
    window.set_size(slint::PhysicalSize::new(width, height));
    let ui = AppWindow::new().unwrap();
    ui.show().unwrap();
    ui.global::<Adapt>().set_width(WIDTH as f32);

    let (mut launcher, _requests) = launcher();
    sample(&mut launcher);
    launcher.wall.view_height = HEIGHT as f32;
    launcher.wall.compact = false;
    let mut models = Models::default();
    ui.set_rows(ModelRc::from(models.rows.clone()));
    launcher.touch(dirty::ALL);
    apply(&ui, &mut launcher, &mut models);

    // Entrance animations run on real time; let them end before the frame is taken.
    std::thread::sleep(Duration::from_millis(1500));
    slint::platform::update_timers_and_animations();
    let mut pixels = vec![PremultipliedRgbaColor::default(); (width * height) as usize];
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, width as usize);
    }));

    let mut image = image::RgbaImage::new(width, height);
    for (target, pixel) in image.pixels_mut().zip(&pixels) {
        // The window is opaque: every pixel is already unpremultiplied.
        *target = image::Rgba([pixel.red, pixel.green, pixel.blue, 255]);
    }
    let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/readme");
    std::fs::create_dir_all(&out).unwrap();
    image.save(out.join("launcher-home.png")).unwrap();
}
