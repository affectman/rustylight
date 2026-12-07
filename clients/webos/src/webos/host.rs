//! The launcher's worker on webOS: the files of the app and the start of a session.
use super::session;
use anyhow::{Result, anyhow, ensure};
use rustylight_app::{Begin, Client, Info, VideoCodec};
use rustylight_launcher::{Host, Notice, Prefs, lenient};
use rustylight_tv::{
    Store,
    front::read_settings,
    session::Plan,
    settings::agree,
    store::{PREFS, PROFILE},
};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

pub struct TvHost {
    pub store: Arc<Store>,
    /// Bumped on every write of the profile, by this host or by a finished session.
    pub generation: Arc<AtomicU64>,
    pub seen: u64,
    pub codecs: Vec<VideoCodec>,
    pub notice: Option<String>,
}

impl Host for TvHost {
    fn load_client(&mut self) -> Result<Client> {
        let generation = self.generation.load(Ordering::Acquire);
        let client = Client::new(self.store.read(PROFILE)?.as_deref())?;
        self.seen = generation;
        Ok(client)
    }

    fn save_client(&mut self, client: &Client) -> Result<()> {
        self.store.write(PROFILE, &client.snapshot()?)?;
        self.seen = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        Ok(())
    }

    fn client_changed(&mut self) -> bool {
        self.generation.load(Ordering::Acquire) != self.seen
    }

    fn reset_client(&mut self) -> Result<()> {
        if let Some(copy) = self.store.set_aside(PROFILE)? {
            log::warn!(
                "Profile reset; the previous one is kept at {}",
                copy.display()
            );
            self.notice = Some(copy.display().to_string());
        }
        Ok(())
    }

    fn startup_notice(&mut self) -> Option<Notice> {
        self.notice.take().map(|detail| Notice {
            message: "Профиль не прочитан и начат заново. Копия старого профиля:",
            detail,
        })
    }

    fn load_prefs(&mut self) -> Result<Prefs> {
        let Some(bytes) = self.store.read(PREFS)? else {
            // A first start speaks the system's language.
            let mut prefs = Prefs::default();
            prefs.language = rustylight_launcher::locale::Language::system();
            return Ok(prefs);
        };
        let read = lenient::from_slice::<Prefs>(&bytes);
        if !read.is_clean() {
            log::warn!(
                "Launcher preferences replaced by defaults: {}",
                read.dropped.join(", ")
            );
        }
        Ok(read.value)
    }

    fn save_prefs(&mut self, prefs: &Prefs) -> Result<()> {
        self.store.write(PREFS, &serde_json::to_vec_pretty(prefs)?)
    }

    fn reset_prefs(&mut self) -> Result<()> {
        if let Some(copy) = self.store.set_aside(PREFS)? {
            log::warn!(
                "Preferences reset; the previous file is kept at {}",
                copy.display()
            );
        }
        Ok(())
    }

    fn cover_cache(&self) -> Option<std::path::PathBuf> {
        Some(self.store.folder("covers"))
    }

    /// Prepares the session here, on the worker (the host is asked over the network), and
    /// hands it to the UI thread, which runs it in the same window. The launcher hears the
    /// end through `session_ended`.
    fn play(
        &mut self,
        client: &mut Client,
        info: &Info,
        app: i32,
        mode: &str,
        preset: Option<i32>,
    ) -> Result<bool> {
        let settings = read_settings(&self.store).with_preset(preset);
        // The session runs on its own copy; the worker keeps its client for the wall.
        let mut own = Client::new(Some(&client.snapshot()?))?;
        let info = own.inspect(&info.address)?;
        ensure!(
            info.paired,
            "Сопряжение отозвано. Откройте компьютер и создайте новое."
        );
        let agreed = agree(&settings, info.codec_modes, &self.codecs)
            .ok_or_else(|| anyhow!("Нет кодека, который понимают и компьютер, и телевизор"))?;
        let plan = Plan {
            app,
            begin: begin(mode)?,
            agreed,
            auto_end_app: settings.auto_end_app,
        };
        rustylight_launcher::slint::invoke_from_event_loop(move || {
            session::start(own, plan, settings);
        })
        .map_err(|error| anyhow!("Не удалось открыть сеанс: {error}"))?;
        Ok(false)
    }
}

fn begin(mode: &str) -> Result<Begin> {
    Ok(match mode {
        "launch" => Begin::Launch,
        "resume" => Begin::Resume,
        "takeover" => Begin::TakeOver,
        other => Begin::Switch(
            other
                .strip_prefix("switch:")
                .ok_or_else(|| anyhow!("Неизвестный режим запуска"))?
                .parse()?,
        ),
    })
}
