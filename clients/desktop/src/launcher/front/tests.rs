use super::{presets::*, *};
use crate::config::settings::*;
use rustylight_launcher::SettingKind;

fn front() -> DesktopFront {
    DesktopFront::new(
        &Settings::default(),
        Caps::new(crate::media::video::caps::H264),
    )
}

#[test]
fn bitrate_slider_round_trips_on_a_log_scale() {
    for kbps in [500, 8000, 18000, 62000, 150_000, 500_000] {
        let back = bitrate_from_position(bitrate_position(kbps));
        assert!(back.abs_diff(kbps) <= 500, "{kbps} -> {back}");
    }
    assert_eq!(bitrate_from_position(-1.), 500);
    assert_eq!(bitrate_from_position(2.), 500_000);
}

#[test]
fn launches_use_current_settings_and_device_codec_support() {
    let playback = Playback::default();
    assert_eq!(
        launch_profile(Profile::default(), playback, true, None),
        Profile::default()
    );
    let gaming = launch_profile(Profile::gaming(), playback, false, None);
    assert!(!gaming.hevc && gaming.fps == 120);
    let automatic = Playback {
        auto_bitrate: true,
        ..playback
    };
    assert_eq!(
        launch_profile(Profile::gaming(), automatic, true, None).bitrate_kbps,
        recommended_bitrate(Profile::gaming())
    );
}

#[test]
fn an_app_preset_keeps_its_bitrate_under_automatic_bitrate() {
    let automatic = Playback {
        auto_bitrate: true,
        ..Playback::default()
    };
    let economical = presets()
        .iter()
        .position(|preset| preset.bitrate_kbps < recommended_bitrate(*preset))
        .expect("a preset below the recommended bitrate");
    let preset = presets()[economical];
    let launched = app_launch_profile(
        Profile::default(),
        Some(economical as i32),
        automatic,
        true,
        None,
    );
    assert_eq!(launched.bitrate_kbps, preset.bitrate_kbps);
    let general = app_launch_profile(Profile::gaming(), None, automatic, true, None);
    assert_eq!(general.bitrate_kbps, recommended_bitrate(Profile::gaming()));
}

#[test]
fn edits_made_while_saving_are_kept() {
    let mut front = front();
    front.draft.record_metrics = !front.saved.record_metrics;
    let saved = front.draft;
    drop(front.save().unwrap());
    // The user changes something else before the save finishes.
    front.draft.profile.fps = if saved.profile.fps == 60 { 120 } else { 60 };
    let edited = front.draft;
    front.load(saved.profile, saved.record_metrics, &Prefs::default());
    assert_eq!(front.saved.record_metrics, saved.record_metrics);
    assert!(front.draft == edited, "the newer edit stays in the draft");
    // Nothing changed meanwhile: the draft follows what was saved.
    drop(front.save().unwrap());
    front.load(edited.profile, edited.record_metrics, &Prefs::default());
    assert!(front.draft == front.saved);
}

#[test]
fn presets_follow_hardware_and_custom_values_are_kept() {
    let mut front = front();
    front.pick_preset(1);
    assert_eq!(
        front.draft.profile,
        Profile::default(),
        "HEVC preset needs a decoder"
    );
    front.caps = Caps::new(crate::media::video::caps::H264 | crate::media::video::caps::HEVC);
    front.pick_preset(1);
    assert_eq!(front.draft.profile, Profile::gaming());
    assert_eq!(front.preset_index(), 1);
    front.set_choice("rate", 1);
    assert_eq!(front.draft.profile.fps, 60);
    assert_eq!(
        front.preset_index(),
        3,
        "edited values become the custom preset"
    );
    assert!(front.dirty());
}

#[test]
fn display_settings_set_any_listed_size_and_rate_and_the_stream_page_shows_it() {
    let mut front = front();
    let ultrawide = CUSTOM_RESOLUTIONS
        .iter()
        .position(|size| *size == (3440, 1440))
        .unwrap();
    front.set_choice("custom-resolution", ultrawide as i32);
    let rate = CUSTOM_RATES.iter().position(|fps| *fps == 144).unwrap();
    front.set_choice("custom-rate", rate as i32);
    let profile = front.draft.profile;
    assert_eq!(
        (profile.width, profile.height, profile.fps),
        (3440, 1440, 144)
    );
    assert_eq!(front.preset_index(), 3, "a custom profile");
    // The stream page lists the custom size and rate as the current choice.
    let resolutions = front.resolution_options();
    assert!(resolutions.iter().any(|(size, _)| *size == (3440, 1440)));
    assert!(front.rate_options().iter().any(|(fps, _)| *fps == 144));
    // A size from elsewhere stays selectable at the top of the list.
    front.draft.profile.width = 1000;
    front.draft.profile.height = 700;
    assert_eq!(front.custom_resolutions()[0], (1000, 700));
}

#[test]
fn hdr_excludes_full_range_and_av1_needs_a_decoder() {
    let mut front = front();
    front.set_flag("full-range", true);
    front.set_flag("hdr", true);
    assert!(!front.draft.playback.full_range);
    front.set_flag("full-range", true);
    assert!(!front.draft.playback.full_range);
    front.set_choice("codec", 4);
    assert_ne!(front.draft.playback.codec, CodecPreference::Av1);
    front.caps = Caps::new(crate::media::video::caps::AV1);
    front.set_choice("codec", 4);
    assert_eq!(front.draft.playback.codec, CodecPreference::Av1);
    assert!(front.draft.playback.validate().is_ok());
}

#[test]
fn manual_bitrate_starts_from_the_automatic_value() {
    let mut front = front();
    front.set_flag("auto-bitrate", true);
    front.set_level("bitrate", 1.);
    assert_eq!(
        front.draft.profile.bitrate_kbps,
        Profile::default().bitrate_kbps
    );
    front.set_flag("auto-bitrate", false);
    assert_eq!(
        front.draft.profile.bitrate_kbps,
        recommended_bitrate(Profile::default())
    );
}

#[test]
fn saving_moves_the_baseline_and_keeps_the_draft_language() {
    let mut front = front();
    front.set_choice("language", 1);
    front.set_flag("vsync", true);
    assert!(front.dirty());
    let _job = front.save().unwrap();
    let mut prefs = Prefs::default();
    prefs.language = Language::from_code("en").unwrap();
    front.load(Profile::default(), false, &prefs);
    assert!(!front.dirty());
    assert!(front.saved.playback.vsync);
    assert_eq!(front.language(), Language::from_code("en").unwrap());
}

#[test]
fn every_control_of_the_settings_pages_changes_the_draft() {
    use rustylight_launcher::slint::Model;
    let (updates, _kept) = std::sync::mpsc::channel();
    let sender = rustylight_launcher::Sender::new(updates, std::sync::Arc::new(|| {}));
    let cx = Context {
        language: Language::from_index(0),
        hosts: &[],
        sender: &sender,
    };
    let mut controls = 0;
    for section in front().sections(&cx) {
        for item in section.items.iter() {
            // A control the pages draw and no setter applies would leave the draft as it was.
            let mut front = front();
            match item.kind {
                SettingKind::Toggle => front.set_flag(&item.key, !item.checked),
                SettingKind::Choice | SettingKind::Picker => {
                    front.set_choice(&item.key, i32::from(item.selected == 0));
                }
                SettingKind::Slider => {
                    front.set_level(&item.key, if item.value > 0.5 { 0. } else { 1. });
                }
                SettingKind::Button | SettingKind::Note => continue,
            }
            assert!(front.dirty(), "{} changes nothing", item.key);
            controls += 1;
        }
    }
    assert!(controls >= 25, "only {controls} controls on the pages");
}
