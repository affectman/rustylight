//! The client: stored state, the computers it knows and the one it has selected.
use crate::{App, AudioLayout, ClipboardChannel, Stream, StreamOptions};
use crate::{
    Profile,
    state::{HostStatus, Info, Remembered, Selected, State, Trusted},
    user_error,
};
use anyhow::{Context, Result, ensure};
use rustylight_host::{Address, Host, Identity};
use std::time::Duration;

pub struct Client {
    pub(crate) state: State,
    pub(crate) selected: Option<Selected>,
    pub(crate) stream: Option<Stream>,
    pub(crate) clipboard: Option<ClipboardChannel>,
}

/// What became of a session report: the computer keeps it, or it does not take reports
/// (Sunshine, an older Rustyshine) and the report stays with the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportDelivery {
    Sent,
    Unsupported,
}

pub fn discover_hosts(timeout: Duration) -> Result<Vec<(String, String)>> {
    Ok(rustylight_host::discover(timeout)?
        .into_iter()
        .map(|(name, address)| (name, address.to_string()))
        .collect())
}

impl Client {
    pub fn new(state: Option<&[u8]>) -> Result<Self> {
        let state = match state {
            Some(bytes) => {
                serde_json::from_slice(bytes).context("Не удалось прочитать профиль клиента")?
            }
            None => State {
                identity: Identity::generate()?,
                hosts: vec![],
                last: None,
                remembered: vec![],
                profile: Profile::default(),
                record_metrics: false,
                last_options: StreamOptions::default(),
                host_names: Default::default(),
            },
        };
        Ok(Self {
            state,
            selected: None,
            stream: None,
            clipboard: None,
        })
    }

    pub fn snapshot(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&self.state)?)
    }

    /// What to save when another writer saved `newer` since this client read the profile: the
    /// other writer's profile, with this client's record of the last session laid over it. On
    /// Android the player keeps the profile it read at the start of the session while the
    /// launcher may pair, rename or forget computers; saving the player's whole copy would undo
    /// that. A last session on a computer the newer profile no longer knows is dropped.
    pub fn snapshot_over(&self, newer: &[u8]) -> Result<Vec<u8>> {
        let mut state: State =
            serde_json::from_slice(newer).context("Не удалось прочитать профиль клиента")?;
        state.last = self
            .state
            .last
            .clone()
            .filter(|(address, _, _)| state.address_id(address).is_some());
        state.last_options = self.state.last_options;
        Ok(serde_json::to_vec(&state)?)
    }

    pub fn saved(&self) -> Vec<(String, String)> {
        let mut hosts: Vec<_> = self
            .state
            .hosts
            .iter()
            .map(|h| (h.id.clone(), h.name.clone(), h.address.clone()))
            .collect();
        for host in self.state.remembered.iter().rev() {
            if !hosts.iter().any(|(id, _, _)| id == &host.id) {
                hosts.push((host.id.clone(), host.name.clone(), host.address.clone()));
            }
        }
        hosts
            .into_iter()
            .map(|(id, name, address)| {
                (
                    self.state.host_names.get(&id).cloned().unwrap_or(name),
                    address,
                )
            })
            .collect()
    }

    pub fn profile(&self) -> Profile {
        self.state.profile
    }

    pub fn record_metrics(&self) -> bool {
        self.state.record_metrics
    }

    pub fn set_record_metrics(&mut self, enabled: bool) {
        self.state.record_metrics = enabled;
    }

    pub fn set_profile(&mut self, profile: Profile) -> Result<()> {
        profile.validate()?;
        self.state.profile = profile;
        Ok(())
    }

    /// Probe remembered endpoints without changing the selected host or certificate pins.
    pub fn host_statuses(&self) -> Vec<HostStatus> {
        let mut statuses = Vec::new();
        let state = &self.state;
        for batch in self.saved().chunks(4) {
            std::thread::scope(|scope| {
                let probes: Vec<_> = batch
                    .iter()
                    .map(|(name, address)| {
                        scope.spawn(move || {
                            let result = state.lookup(address);
                            let (info, error) = match result {
                                Ok(selected) => (Some(selected.info), None),
                                Err(error) => (None, Some(user_error(&error))),
                            };
                            HostStatus {
                                name: info
                                    .as_ref()
                                    .map_or_else(|| name.clone(), |i| i.name.clone()),
                                address: address.clone(),
                                info,
                                error,
                            }
                        })
                    })
                    .collect();
                for ((name, address), probe) in batch.iter().zip(probes) {
                    statuses.push(probe.join().unwrap_or_else(|_| HostStatus {
                        name: name.clone(),
                        address: address.clone(),
                        info: None,
                        error: Some("Сбой проверки компьютера".into()),
                    }));
                }
            });
        }
        statuses
    }

    pub fn last(&self) -> Option<(String, i32, Profile)> {
        self.state.last.clone()
    }

    pub fn last_options(&self) -> StreamOptions {
        self.state.last_options
    }

    pub fn discover(&self) -> Result<Vec<(String, String)>> {
        discover_hosts(Duration::from_secs(4))
    }

    pub fn inspect(&mut self, address: &str) -> Result<Info> {
        ensure!(
            self.stream.is_none(),
            "Сначала отключитесь от текущего потока"
        );
        self.selected = None;
        let selected = self.state.lookup(address)?;
        let info = selected.info.clone();
        let canonical = info.address.clone();
        if info.paired
            && let Some(h) = self.state.hosts.iter_mut().find(|h| h.id == info.id)
        {
            if let Some((a, _, _)) = &mut self.state.last
                && *a == h.address
            {
                a.clone_from(&canonical);
            }
            h.address.clone_from(&canonical);
            h.name.clone_from(&info.name);
            if info.mac.is_some() {
                h.mac = info.mac;
            }
        }
        self.state.remembered.retain(|h| h.address != canonical);
        self.state.remembered.push(Remembered {
            id: info.id.clone(),
            name: info.name.clone(),
            address: canonical,
        });
        self.selected = Some(selected);
        Ok(info)
    }

    /// The id of the saved computer at this address: what launcher preferences are keyed by.
    pub fn host_id(&self, address: &str) -> Option<String> {
        let address = address.parse::<Address>().ok()?.to_string();
        self.state.address_id(&address).map(str::to_owned)
    }

    /// Forget an address only in response to an explicit user action.
    pub fn forget(&mut self, address: &str) -> Result<()> {
        ensure!(
            self.stream.is_none(),
            "Сначала отключитесь от текущего потока"
        );
        let address = address.parse::<Address>()?.to_string();
        let id = self
            .state
            .hosts
            .iter()
            .find(|h| h.address == address)
            .map(|h| h.id.clone())
            .or_else(|| {
                self.state
                    .remembered
                    .iter()
                    .find(|h| h.address == address)
                    .map(|h| h.id.clone())
            });
        let mut forgotten = vec![address];
        forgotten.extend(
            self.state
                .remembered
                .iter()
                .filter(|h| Some(&h.id) == id.as_ref())
                .map(|h| h.address.clone()),
        );
        forgotten.extend(
            self.state
                .hosts
                .iter()
                .filter(|h| Some(&h.id) == id.as_ref())
                .map(|h| h.address.clone()),
        );
        self.state.hosts.retain(|h| !forgotten.contains(&h.address));
        if let Some(id) = id {
            self.state.host_names.remove(&id);
        }
        self.state
            .remembered
            .retain(|h| !forgotten.contains(&h.address));
        if self
            .state
            .last
            .as_ref()
            .is_some_and(|(a, _, _)| forgotten.contains(a))
        {
            self.state.last = None;
        }
        self.selected = None;
        Ok(())
    }

    pub fn pair(&mut self, pin: &str) -> Result<()> {
        self.pair_while(pin, &|| true)
    }

    /// [`Self::pair`] that the caller can abandon: it ends within a fraction of a second after
    /// `live` turns false and leaves the stored hosts unchanged.
    pub fn pair_while(&mut self, pin: &str, live: &dyn Fn() -> bool) -> Result<()> {
        ensure!(
            pin.len() == 4 && pin.bytes().all(|b| b.is_ascii_digit()),
            "PIN должен состоять из четырёх цифр"
        );
        let s = self
            .selected
            .as_mut()
            .context("Сначала выберите компьютер")?;
        let cert = s.host.pair_while(pin, live)?;
        ensure!(live(), "Сопряжение отменено");
        let host = Host::new(
            s.address.clone(),
            self.state.identity.clone(),
            Some(cert.clone()),
        )?;
        let verified = host.info()?;
        ensure!(
            verified.paired && verified.id == s.info.id,
            "Хост не подтвердил сопряжение"
        );
        self.state
            .hosts
            .retain(|h| h.id != s.info.id && h.address != s.address.to_string());
        self.state.hosts.push(Trusted {
            id: verified.id,
            name: verified.name,
            address: s.address.to_string(),
            cert,
            mac: verified.mac,
        });
        s.info.paired = true;
        s.info.mac = verified.mac;
        s.info.codec_modes = verified.codec_modes;
        s.info.utf8_text = verified.utf8_text;
        s.info.sunshine = verified.sunshine;
        s.info.max_audio_channels = verified.max_audio_channels;
        s.host = host;
        Ok(())
    }

    pub(crate) fn selected(&self) -> Result<&Selected> {
        let s = self.selected.as_ref().context("Выберите компьютер")?;
        ensure!(s.info.paired, "Требуется сопряжение с компьютером");
        Ok(s)
    }

    pub fn apps(&self) -> Result<Vec<App>> {
        self.selected()?.host.apps()
    }

    pub fn app_asset(&self, app: i32) -> Result<Option<Vec<u8>>> {
        self.selected()?.host.app_asset(app)
    }

    /// Continue loading covers in the background using the selected host's existing TLS config.
    pub fn asset_loader(&self) -> Result<impl Fn(i32) -> Result<Option<Vec<u8>>> + Send + use<>> {
        let host = self.selected()?.host.clone();
        Ok(move |app| host.app_asset(app))
    }

    /// Hand a session report to the saved computer with this id, if it keeps them (Rustyshine).
    /// The computer is asked at its current address, so a report recorded before the computer
    /// moved still reaches it.
    pub fn send_report(&mut self, host_id: &str, report: &[u8]) -> Result<ReportDelivery> {
        let address = self
            .state
            .hosts
            .iter()
            .find(|host| host.id == host_id)
            .map(|host| host.address.clone())
            .context("Компьютер этого отчёта больше не сохранён")?;
        let info = self.inspect(&address)?;
        ensure!(
            info.id == host_id,
            "По адресу компьютера {address} теперь отвечает другой компьютер"
        );
        if !info.offers_reports() {
            return Ok(ReportDelivery::Unsupported);
        }
        self.selected()?.host.send_report(report)?;
        Ok(ReportDelivery::Sent)
    }

    pub fn wake_host(&self, address: &str) -> Result<()> {
        let address = address.parse::<Address>()?.to_string();
        let id = self
            .state
            .address_id(&address)
            .context("Компьютер не сохранён")?;
        let mac = self
            .state
            .hosts
            .iter()
            .find(|h| h.id == id)
            .and_then(|h| h.mac)
            .context("MAC-адрес недоступен. Подключитесь к компьютеру в локальной сети.")?;
        let last = address
            .parse::<Address>()
            .ok()
            .and_then(|address| address.ip());
        rustylight_host::wake_at(mac, last)
    }

    pub fn rename_host(&mut self, address: &str, name: &str) -> Result<()> {
        let address = address.parse::<Address>()?.to_string();
        let id = self
            .state
            .address_id(&address)
            .context("Компьютер не сохранён")?
            .to_owned();
        let name = name.trim();
        ensure!(
            name.chars().count() <= 80 && !name.chars().any(char::is_control),
            "Некорректное имя компьютера"
        );
        if name.is_empty() {
            self.state.host_names.remove(&id);
        } else {
            self.state.host_names.insert(id, name.into());
        }
        Ok(())
    }

    pub fn supports_utf8_text(&self) -> bool {
        self.selected().is_ok_and(|s| s.info.utf8_text)
    }

    pub fn supports_touch_input(&self) -> bool {
        self.stream
            .as_ref()
            .is_some_and(Stream::supports_touch_input)
    }

    pub fn audio_layout(&self) -> Option<&AudioLayout> {
        self.stream.as_ref().map(Stream::audio_layout)
    }
}
