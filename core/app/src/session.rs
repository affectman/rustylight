//! A stream on the selected computer: starting it, switching apps, resuming it elsewhere or
//! after a loss, talking to it and ending it.
use crate::{
    Client, Profile,
    profile::{select_video, supports_video},
};
use crate::{ClipboardChannel, Event, Input, Stream, StreamOptions, VideoCodec, extensions};
use anyhow::{Context, Result, bail, ensure};
use rustylight_stream::Config;
use std::time::{Duration, Instant};

/// How a stream begins on the selected host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Begin {
    Launch,
    Resume,
    /// Continue the game another paired device runs (Rustyshine).
    TakeOver,
    /// Close the app the host runs (`expected`) and start another.
    Switch(i32),
}

/// How the host is asked for a session.
#[derive(Clone, Copy, PartialEq, Eq)]
enum How {
    Start,
    Resume,
    /// Resume the game another device runs; the host ends that device's stream.
    TakeOver,
}

impl How {
    fn resuming(resume: bool) -> Self {
        if resume { Self::Resume } else { Self::Start }
    }
}

/// One request for a stream on the selected computer.
struct Launch {
    app: i32,
    how: How,
    profile: Profile,
    options: StreamOptions,
    /// Bounds a resume attempt of the recovery window.
    deadline: Option<Instant>,
}

impl Launch {
    fn new(app: i32, how: How, profile: Profile, options: StreamOptions) -> Self {
        Self {
            app,
            how,
            profile,
            options,
            deadline: None,
        }
    }
}

impl Client {
    pub fn start(&mut self, app: i32, resume: bool, profile: Profile) -> Result<()> {
        let mut options = StreamOptions::default();
        if resume
            && let Some((address, last_app, last_profile)) = self.state.last.as_ref()
            && *last_app == app
            && *last_profile == profile
            && self.state.address_id(address) == Some(self.selected()?.info.id.as_str())
        {
            options = self.state.last_options;
        }
        self.start_with_options(app, resume, profile, options)
    }

    pub(crate) fn validate_start(&self, profile: Profile, options: StreamOptions) -> Result<()> {
        ensure!(self.stream.is_none(), "Поток уже запущен");
        profile.validate()?;
        let s = self.selected()?;
        let info = &s.info;
        ensure!(
            info.sunshine
                || (profile.width <= 3840
                    && profile.height <= 2160
                    && profile.fps <= 120
                    && profile.bitrate_kbps <= 250000),
            "Выбранный профиль превышает ограничения хоста"
        );
        let codec = options.video_codec(profile.hevc);
        ensure!(
            codec != VideoCodec::H264 || !options.hdr,
            "HDR требует HEVC или AV1"
        );
        ensure!(
            supports_video(info.codec_modes, codec, options),
            "Хост не поддерживает выбранный кодек или цветовой режим"
        );
        ensure!(
            matches!(options.audio_channels, 2 | 6 | 8),
            "Некорректная раскладка звука"
        );
        ensure!(
            options.audio_channels <= info.max_audio_channels,
            "Хост не поддерживает выбранное количество аудиоканалов"
        );
        Ok(())
    }

    pub fn select_video(
        &self,
        options: StreamOptions,
        decodable: impl IntoIterator<Item = VideoCodec>,
    ) -> Result<Option<VideoCodec>> {
        Ok(select_video(
            self.selected()?.info.codec_modes,
            options,
            decodable,
            |_| true,
        ))
    }

    pub fn switch_app(
        &mut self,
        app: i32,
        expected: i32,
        profile: Profile,
        options: StreamOptions,
    ) -> Result<()> {
        self.begin(Begin::Switch(expected), app, profile, options, &|| true)
    }

    /// Start a stream that the caller can abandon, for example when the user closes the window
    /// while the host is still starting the app: `live` is checked during every request.
    pub fn begin(
        &mut self,
        begin: Begin,
        app: i32,
        profile: Profile,
        options: StreamOptions,
        live: &dyn Fn() -> bool,
    ) -> Result<()> {
        let request = |how| Launch::new(app, how, profile, options);
        match begin {
            Begin::Launch => self.launch(request(How::Start), live),
            Begin::Resume => self.launch(request(How::Resume), live),
            Begin::TakeOver => {
                ensure!(
                    self.selected()?.info.extensions & extensions::SESSION_TAKEOVER != 0,
                    "Хост не разрешает переносить сеанс"
                );
                self.launch(request(How::TakeOver), live)
            }
            Begin::Switch(expected) => self.switch(app, expected, profile, options, live),
        }
    }

    pub(crate) fn switch(
        &mut self,
        app: i32,
        expected: i32,
        profile: Profile,
        options: StreamOptions,
        live: &dyn Fn() -> bool,
    ) -> Result<()> {
        let address = self.selected()?.address.to_string();
        ensure!(
            self.apps()?.iter().any(|entry| entry.id == app),
            "Приложение удалено из каталога"
        );
        let info = self.inspect(&address)?;
        self.validate_start(profile, options)?;
        let resume = info.busy && info.current_game == app;
        if info.busy && !resume {
            ensure!(
                info.current_game == expected,
                "Сеанс изменился. Обновите каталог и подтвердите переключение."
            );
            self.cancel_expected(expected)?;
        }
        ensure!(live(), "Запуск отменён");
        self.launch(
            Launch::new(app, How::resuming(resume), profile, options),
            live,
        )
    }

    pub fn start_with_options(
        &mut self,
        app: i32,
        resume: bool,
        profile: Profile,
        options: StreamOptions,
    ) -> Result<()> {
        self.launch(
            Launch::new(app, How::resuming(resume), profile, options),
            &|| true,
        )
    }

    /// [`Self::begin`] for a caller that has to stay responsive while the host starts the app:
    /// the start runs on a copy of this client, on any thread. The copy comes back with the
    /// outcome, after a failure too, because a start changes what is stored (the last session,
    /// the app it closed) before it can fail.
    pub fn prepare_begin<F: Fn() -> bool + Send + 'static>(
        &self,
        begin: Begin,
        app: i32,
        profile: Profile,
        options: StreamOptions,
        live: F,
    ) -> Result<impl FnOnce() -> (Self, Result<()>) + Send + use<F>> {
        ensure!(self.stream.is_none(), "Поток уже запущен");
        let mut client = Self {
            state: self.state.clone(),
            selected: self.selected.clone(),
            stream: None,
            clipboard: None,
        };
        Ok(move || {
            let outcome = client.begin(begin, app, profile, options, &live);
            (client, outcome)
        })
    }

    /// Prepare a resume attempt that can run independently of the player's UI thread.
    pub fn prepare_resume<F: Fn() -> bool + Send + 'static>(
        &self,
        app: i32,
        profile: Profile,
        options: StreamOptions,
        deadline: Instant,
        live: F,
    ) -> Result<impl FnOnce() -> Result<Self> + Send + use<F>> {
        ensure!(
            self.stream.is_none(),
            "Отключите текущий поток перед восстановлением"
        );
        let mut client = Self {
            state: self.state.clone(),
            selected: self.selected.clone(),
            stream: None,
            clipboard: None,
        };
        Ok(move || {
            let request = Launch {
                deadline: Some(deadline),
                ..Launch::new(app, How::Resume, profile, options)
            };
            client.launch(request, &live)?;
            Ok(client)
        })
    }

    /// Continue the game another paired device is running on this Rustyshine host.
    /// The host ends that device's stream; the game keeps running.
    pub fn take_over(&mut self, app: i32, profile: Profile, options: StreamOptions) -> Result<()> {
        self.begin(Begin::TakeOver, app, profile, options, &|| true)
    }

    /// `deadline` bounds a resume attempt of the recovery window; `live` turns false when the
    /// caller gives up.
    fn launch(&mut self, request: Launch, live: &dyn Fn() -> bool) -> Result<()> {
        let Launch {
            app,
            how,
            profile,
            mut options,
            deadline,
        } = request;
        let resume = how != How::Start;
        let takeover = how == How::TakeOver;
        self.validate_start(profile, options)?;
        let s = self.selected()?;
        // Enable only what both the user and this host want.
        options.extensions &= s.info.extensions & extensions::KNOWN;
        let live = || deadline.is_none_or(|deadline| Instant::now() < deadline) && live();
        ensure!(
            live(),
            if deadline.is_some() {
                "Попытка восстановления отменена или истекла"
            } else {
                "Запуск отменён"
            }
        );
        let mode = (profile.width, profile.height, profile.fps);
        let launch = if let Some(deadline) = deadline {
            s.host.resume_session_with_timeout(
                app,
                mode,
                options.audio_channels,
                options.local_audio,
                options.hdr,
                deadline.saturating_duration_since(Instant::now()),
                &live,
            )
        } else {
            s.host.start_session_while(
                app,
                resume,
                mode,
                options.audio_channels,
                options.local_audio,
                options.hdr,
                takeover,
                &live,
            )
        }
        .context(if takeover {
            "Перенос сеанса с другого устройства"
        } else if resume {
            "Возобновление приложения по HTTPS"
        } else {
            "Запуск приложения по HTTPS"
        })?;
        let address = s.address.to_string();
        let last_options = options;
        options.require_full_encryption |= needs_full_encryption(launch.remote.ip());
        let stream = Stream::connect_with_budget(
            Config {
                url: launch.url,
                key: launch.key,
                key_id: launch.key_id,
                width: profile.width,
                height: profile.height,
                fps: profile.fps,
                hevc: profile.hevc,
                bitrate_kbps: profile.bitrate_kbps,
            },
            options,
            Some(launch.remote),
            deadline,
            live,
        );
        let clipboard = stream
            .as_ref()
            .ok()
            .filter(|_| options.extensions & extensions::CLIPBOARD_BINARY != 0)
            .map(|stream| s.host.clipboard_channel(launch.remote, stream.liveness()))
            .transpose();
        self.state.last = Some((address, app, profile));
        self.state.last_options = last_options;
        self.clipboard = clipboard?;
        self.stream = Some(stream?);
        Ok(())
    }

    pub fn send(&self, input: Input) -> Result<()> {
        self.stream
            .as_ref()
            .context("Нет активного потока")?
            .send(input)
    }

    pub fn poll(&self, wait: Duration) -> Result<Option<Event>> {
        use std::sync::mpsc::RecvTimeoutError;
        match self
            .stream
            .as_ref()
            .context("Нет активного потока")?
            .recv_timeout(wait)
        {
            Ok(e) => Ok(Some(e)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => bail!("Связь с хостом прервана"),
        }
    }

    pub fn stream_metrics(&self) -> Option<rustylight_stream::StreamMetrics> {
        self.stream.as_ref().map(Stream::metrics)
    }

    /// The active stream, for Rustyshine extension calls (clipboard, displays, microphone).
    pub fn stream(&self) -> Option<&Stream> {
        self.stream.as_ref()
    }

    pub fn clipboard_channel(&self) -> Option<ClipboardChannel> {
        self.clipboard
            .as_ref()
            .filter(|channel| channel.is_live())
            .cloned()
    }

    pub fn disconnect(&mut self) {
        self.clipboard = None;
        // Dropping the stream asks the control worker to release its pressed inputs.
        self.stream = None;
    }

    pub fn cancel(&mut self) -> Result<()> {
        self.disconnect();
        self.cancel_on_host()
    }

    /// Restart the selected host's computer: the way back to a desktop that can no
    /// longer be reached. Whatever ran there is gone, so no session is left to resume.
    pub fn restart_host(&mut self) -> Result<()> {
        self.disconnect();
        self.selected()?.host.restart()?;
        self.forget_last_session()
    }

    /// The selected host puts its computer to sleep when this client asks.
    pub fn offers_sleep(&self) -> bool {
        self.selected().is_ok_and(|s| s.info.offers_sleep())
    }

    /// Put the selected host's computer to sleep. The host ends this client's session first,
    /// so there is none left to resume; a game that ran stays open.
    pub fn sleep_host(&mut self) -> Result<()> {
        self.disconnect();
        self.selected()?.host.sleep()?;
        self.forget_last_session()
    }

    pub(crate) fn cancel_on_host(&mut self) -> Result<()> {
        self.selected()?.host.cancel()?;
        self.forget_last_session()
    }

    /// The selected host runs nothing any more: there is no session left to resume.
    pub(crate) fn forget_last_session(&mut self) -> Result<()> {
        let address = self.selected()?.address.to_string();
        if self
            .state
            .last
            .as_ref()
            .is_some_and(|(a, _, _)| a == &address)
        {
            self.state.last = None;
        }
        Ok(())
    }

    /// Recheck the game over the paired connection immediately before ending it.
    /// Sunshine's cancel request has no conditional app parameter.
    pub fn cancel_expected(&mut self, expected: i32) -> Result<()> {
        ensure!(
            self.end_session_app(expected)?,
            "Сеанс изменился. Обновите каталог и подтвердите завершение."
        );
        Ok(())
    }

    /// [`Self::cancel_expected`] for the end of a session ("end the app when I disconnect"):
    /// an app that runs no longer, because it closed itself or never started, is the wanted
    /// outcome and not an error. Another app is left alone and reported. Returns whether the
    /// host was asked to end `expected`.
    pub fn end_session_app(&mut self, expected: i32) -> Result<bool> {
        ensure!(expected != 0, "Нет приложения для завершения");
        self.disconnect();
        let info = self.selected()?.host.info()?;
        ensure!(info.paired, "Требуется сопряжение с компьютером");
        if info.current_game == 0 {
            self.forget_last_session()?;
            return Ok(false);
        }
        ensure!(
            info.current_game == expected,
            "Сеанс изменился. Обновите каталог и подтвердите завершение."
        );
        self.cancel_on_host()?;
        Ok(true)
    }
}

pub(crate) fn needs_full_encryption(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    // Tailscale's IPv6 range is unique-local, but the same shared tunnel as its 100.64/10.
    if rustylight_stream::is_tailscale(ip) {
        return true;
    }
    match ip.to_canonical() {
        IpAddr::V6(ip) => !(ip.is_unique_local() || ip.is_loopback() || ip.is_unicast_link_local()),
        IpAddr::V4(ip) => !(ip.is_private() || ip.is_loopback() || ip.is_link_local()),
    }
}
