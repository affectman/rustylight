//! The stream profile page: resolution, rate, codec, bitrate, colour and sound, what the
//! paired computers support, and the rules between these options.
use super::{
    DesktopFront,
    presets::{CODECS, app_launch_profile, bitrate_from_position, bitrate_position, presets},
};
use crate::config::settings::{CodecPreference, Local, Playback, recommended_bitrate};
use rustylight_app::{Info, Profile, VideoCodec};
use rustylight_launcher::{
    Context, PresetCard, StreamView,
    locale::Language,
    slint::{ModelRc, SharedString, VecModel},
};

fn text(value: impl Into<SharedString>) -> SharedString {
    value.into()
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

fn codec_name(codec: VideoCodec) -> &'static str {
    match codec {
        VideoCodec::H264 => "H.264",
        VideoCodec::Hevc => "HEVC",
        VideoCodec::Av1 => "AV1",
    }
}

impl DesktopFront {
    /// The line under an app's tile: what a launch of it would stream.
    pub(super) fn stream_subtitle(
        &self,
        info: Option<&Info>,
        language: Language,
        preset: Option<i32>,
    ) -> String {
        let profile = app_launch_profile(
            self.saved.profile,
            preset,
            self.saved.playback,
            self.caps.hevc(),
            info,
        );
        let playback = self.saved.playback;
        let resolved = playback.codec.for_host(
            profile.hevc,
            info.map_or(u32::MAX, |info| info.codec_modes),
            self.local(playback, profile),
            playback.stream_options(),
        );
        let mut line = format!(
            "{} × {} · {} {} · {} {}",
            profile.width,
            profile.height,
            profile.fps,
            language.text("Гц"),
            profile.bitrate_kbps / 1000,
            language.text("Мбит/с")
        );
        line.push_str(" · ");
        line.push_str(codec_name(resolved.codec));
        if resolved.options.hdr {
            line.push_str(" · HDR10");
        }
        line
    }

    pub(super) fn stream_view(&self, cx: &Context) -> StreamView {
        let profile = self.draft.profile;
        let playback = self.draft.playback;
        let hz = self.tr("Гц");
        let cards = [
            ("Работа", "H.264 · 18 Мбит/с", true),
            ("Игра 120", "HEVC · 62 Мбит/с", self.caps.hevc()),
            ("Экономно", "H.264 · 8 Мбит/с", true),
        ];
        let mut preset_cards: Vec<PresetCard> = presets()
            .iter()
            .zip(cards)
            .map(|(preset, (name, detail, enabled))| PresetCard {
                big: text(preset.height.to_string()),
                small: text(format!("{} {hz}", preset.fps)),
                name: text(self.tr(name).to_uppercase()),
                detail: text(self.tr(detail)),
                enabled,
            })
            .collect();
        let custom = self.preset_index() == 3;
        preset_cards.push(PresetCard {
            big: text(if custom {
                profile.height.to_string()
            } else {
                "—".to_owned()
            }),
            small: text(if custom {
                format!("{} {hz}", profile.fps)
            } else {
                self.tr("вручную").to_owned()
            }),
            name: text(self.tr("Свой").to_uppercase()),
            detail: text(if custom {
                format!("{} × {}", profile.width, profile.height)
            } else {
                self.tr("Параметры ниже").to_owned()
            }),
            enabled: true,
        });
        let resolutions = self.resolution_options();
        let rates = self.rate_options();
        let bitrate = self.effective_bitrate();
        StreamView {
            presets: model(preset_cards),
            preset: self.preset_index(),
            summary: text(format!(
                "{} × {} · {} {hz} · {:.0} {}",
                profile.width,
                profile.height,
                profile.fps,
                f64::from(bitrate) / 1000.,
                self.tr("Мбит/с")
            )),
            compat: model(self.compatibility(cx.hosts)),
            resolution: resolutions
                .iter()
                .position(|(size, _)| *size == (profile.width, profile.height))
                .unwrap_or(0) as i32,
            resolutions: model(
                resolutions
                    .into_iter()
                    .map(|(_, label)| text(label))
                    .collect(),
            ),
            rate: rates
                .iter()
                .position(|(fps, _)| *fps == profile.fps)
                .unwrap_or(0) as i32,
            rates: model(rates.into_iter().map(|(_, label)| text(label)).collect()),
            codecs: model(
                ["Как в профиле", "Авто", "H.264", "HEVC", "AV1"]
                    .iter()
                    .map(|label| text(self.tr(label)))
                    .collect(),
            ),
            // HEVC also decodes in software where the GPU lacks it; AV1 needs the GPU.
            codec_available: model(vec![
                true,
                true,
                true,
                self.caps.installed(VideoCodec::Hevc),
                self.caps.av1(),
            ]),
            codec: CODECS
                .iter()
                .position(|codec| *codec == playback.codec)
                .unwrap_or(0) as i32,
            auto_bitrate: playback.auto_bitrate,
            bitrate: bitrate_position(bitrate),
            bitrate_text: text(format!(
                "{:.1} {}",
                f64::from(bitrate) / 1000.,
                self.tr("Мбит/с")
            )),
            bitrate_note: text(if bitrate > 150_000 {
                self.tr("Экспериментальный битрейт для совместимого хоста в проводной LAN.")
            } else if playback.auto_bitrate {
                self.tr("Подбирается по разрешению и частоте")
            } else {
                ""
            }),
            hdr: playback.hdr,
            hdr_available: self.caps.ten_bit(),
            chroma: playback.chroma_444,
            chroma_available: self.caps.full_chroma(),
            full_range: playback.full_range,
            audio: match playback.audio_channels {
                6 => 1,
                8 => 2,
                _ => 0,
            },
            audio_options: model(vec![text(self.tr("Стерео")), text("5.1"), text("7.1")]),
        }
    }

    pub(super) fn compatibility(&self, hosts: &[Info]) -> Vec<SharedString> {
        if hosts.is_empty() {
            return vec![text(
                self.tr("Подключите компьютер — здесь появится, что он поддерживает."),
            )];
        }
        let playback = self.draft.playback;
        let options = playback.stream_options();
        hosts
            .iter()
            .map(|info| {
                let profile = self.draft.profile;
                let hevc = profile.hevc && self.caps.hevc() && info.hevc;
                let resolved = playback.codec.for_host(
                    hevc,
                    info.codec_modes,
                    self.local(playback, profile),
                    options,
                );
                let mut parts = vec![codec_name(resolved.codec).to_owned()];
                if resolved.options.hdr {
                    parts.push("HDR10".to_owned());
                }
                if resolved.options.chroma_444 {
                    parts.push("4:4:4".to_owned());
                }
                if let Some(notice) = resolved.notice {
                    parts.push(self.tr(notice).to_owned());
                }
                if playback.audio_channels > info.max_audio_channels {
                    parts.push(format!(
                        "{} {}",
                        self.tr("звук до"),
                        info.max_audio_channels
                    ));
                }
                text(format!("{} — {}", info.name, parts.join(", ")))
            })
            .collect()
    }

    /// What this device's decoder opens for a stream of this profile.
    pub(super) fn local(&self, playback: Playback, profile: Profile) -> Local {
        Local::new(self.caps, playback.decoder, (profile.width, profile.height))
    }

    pub(super) fn pick_stream_preset(&mut self, index: i32) {
        if let Some(preset) = presets().get(index as usize) {
            if preset.hevc && !self.caps.hevc() {
                return;
            }
            self.draft.profile = *preset;
        }
    }

    /// A choice of the stream profile page. False when the key is not one of them.
    pub(super) fn set_stream_choice(&mut self, key: &str, index: usize) -> bool {
        match key {
            "resolution" => {
                if let Some(((width, height), _)) = self.resolution_options().get(index) {
                    self.draft.profile.width = *width;
                    self.draft.profile.height = *height;
                }
            }
            "rate" => {
                if let Some((fps, _)) = self.rate_options().get(index) {
                    self.draft.profile.fps = *fps;
                }
            }
            "codec" => {
                if let Some(codec) = CODECS.get(index)
                    && match codec {
                        CodecPreference::Av1 => self.caps.av1(),
                        CodecPreference::Hevc => self.caps.installed(VideoCodec::Hevc),
                        _ => true,
                    }
                {
                    self.draft.playback.codec = *codec;
                }
            }
            "audio" => self.draft.playback.audio_channels = [2, 6, 8][index.min(2)],
            _ => return false,
        }
        true
    }

    /// A switch of the stream profile page: HDR excludes the full colour range, and manual
    /// bitrate starts from the automatic value. False when the key is not one of them.
    pub(super) fn set_stream_flag(&mut self, key: &str, value: bool) -> bool {
        if key == "auto-bitrate" && !value && self.draft.playback.auto_bitrate {
            self.draft.profile.bitrate_kbps = recommended_bitrate(self.draft.profile);
        }
        let playback = &mut self.draft.playback;
        match key {
            "auto-bitrate" => playback.auto_bitrate = value,
            "hdr" => {
                playback.hdr = value;
                if value {
                    playback.full_range = false;
                }
            }
            "chroma" => playback.chroma_444 = value,
            "full-range" => playback.full_range = value && !playback.hdr,
            _ => return false,
        }
        true
    }

    /// The bitrate slider; it is not active under automatic bitrate. False for other keys.
    pub(super) fn set_stream_level(&mut self, key: &str, value: f32) -> bool {
        if key != "bitrate" {
            return false;
        }
        if !self.draft.playback.auto_bitrate {
            self.draft.profile.bitrate_kbps = bitrate_from_position(value);
        }
        true
    }
}
