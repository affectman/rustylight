//! Dialogs: the menus of a tile and a computer, confirmations, and what each choice does.
use super::{
    Launcher, ROW_HERO, dirty, model, text,
    wall::{HeroAction, TileAction},
};
use crate::backend::Action;
use crate::{AppTarget, Page, Sheet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Cancel,
    Open(String),
    Switch {
        address: String,
        expected: i32,
        app: i32,
    },
    TakeOver(String, i32),
    End(String, i32),
    Refresh(String),
    RenamePrompt(String),
    Rename(String),
    ShowHidden(String, bool),
    /// Lists the host's apps by name (true) or in the host's order: address, host id.
    Sort(String, String, bool),
    ForgetPrompt(String),
    Forget(String),
    RestartPrompt(String),
    Restart(String),
    SleepPrompt(String),
    Sleep(String),
    Hide(String, String, i32, bool),
    Autostart(String, String, Option<i32>),
    Wake(String),
    Front(String, AppTarget),
    PresetPrompt(AppTarget),
    AppPreset(AppTarget, Option<i32>),
    RetryStart,
    ResetSettings,
    ResetProfilePrompt,
    ResetProfile,
}

pub(super) struct SheetState {
    pub(super) title: String,
    pub(super) body: String,
    pub(super) input: Option<(String, String)>,
    pub(super) actions: Vec<(String, Step)>,
    pub(super) danger: bool,
}

impl Launcher {
    pub(super) fn failure(&mut self, message: String) {
        let address = self.recent_address();
        let mut actions = Vec::new();
        if let Some(address) = &address {
            actions.push((
                self.tr("Повторить подключение").to_owned(),
                Step::Open(address.clone()),
            ));
            // A desktop that cannot be reached is what the restart is for.
            if self.offers_restart(address) {
                actions.push((
                    self.tr("Перезагрузить компьютер…").to_owned(),
                    Step::RestartPrompt(address.clone()),
                ));
            }
            if self.hosts.saved.iter().any(|(_, saved)| saved == address) {
                actions.push((
                    self.tr("Удалить компьютер и сопряжение…").to_owned(),
                    Step::ForgetPrompt(address.clone()),
                ));
            }
        }
        actions.push((self.tr("Закрыть").to_owned(), Step::Cancel));
        self.show_sheet(SheetState {
            title: self.tr("Не получилось").to_owned(),
            body: message,
            input: None,
            actions,
            danger: true,
        });
    }

    /// The stored profile or settings could not be read. Nothing is reset without asking: the
    /// original files are kept and resetting the profile needs a second confirmation.
    pub(super) fn show_unavailable(&mut self, message: String) {
        self.show_sheet(SheetState {
            title: self.tr("Сохранённые данные недоступны").to_owned(),
            body: format!(
                "{message}

{}",
                self.tr("Повторите попытку. Если не поможет, сбросьте настройки, а затем профиль. Копии файлов сохранятся.")
            ),
            input: None,
            actions: vec![
                (self.tr("Повторить").to_owned(), Step::RetryStart),
                (self.tr("Сбросить настройки").to_owned(), Step::ResetSettings),
                (self.tr("Сбросить профиль…").to_owned(), Step::ResetProfilePrompt),
                (self.tr("Закрыть").to_owned(), Step::Cancel),
            ],
            danger: true,
        });
    }

    pub fn menu(&mut self) {
        if self.sheet.is_some() || self.page != Page::Home {
            return;
        }
        let Some((row, action)) = self.focused_tile() else {
            if self.wall.focus.0 == ROW_HERO
                && let Some(HeroAction::Play { address, .. }) =
                    self.hero_spec().actions.first().cloned()
            {
                self.host_menu(&address);
            }
            return;
        };
        match action {
            TileAction::Play { address, app } => {
                let Some(info) = self.info(&address).cloned() else {
                    return;
                };
                let hidden = self.prefs.is_hidden(&info.id, app);
                let autostart = self.prefs.autostart(&info.id) == Some(app);
                let title = self.app_title(&address, app).unwrap_or_default();
                let target = AppTarget {
                    address: address.clone(),
                    host_id: info.id.clone(),
                    app,
                    title: title.clone(),
                };
                let presets = self.front.presets(self.language());
                let current = self.prefs.app_preset(&info.id, app);
                let preset_entry = (!presets.is_empty()).then(|| {
                    let name = current
                        .and_then(|index| presets.get(index as usize).cloned())
                        .unwrap_or_else(|| self.tr("как в общем профиле").to_owned());
                    (
                        format!("{}: {name}", self.tr("Профиль")),
                        Step::PresetPrompt(target.clone()),
                    )
                });
                let extra: Vec<_> = preset_entry
                    .into_iter()
                    .chain(
                        self.front
                            .app_menu(self.language())
                            .into_iter()
                            .map(|(label, key)| (label, Step::Front(key, target.clone()))),
                    )
                    .collect();
                self.show_sheet(SheetState {
                    title,
                    body: self.tile_menu_body(&info.name),
                    input: None,
                    actions: extra
                        .into_iter()
                        .chain([
                            (
                                self.tr(if hidden {
                                    "Показать в каталоге"
                                } else {
                                    "Скрыть"
                                })
                                .to_owned(),
                                Step::Hide(address.clone(), info.id.clone(), app, !hidden),
                            ),
                            (
                                self.tr(if autostart {
                                    "Выключить автозапуск"
                                } else {
                                    "Запускать при подключении к компьютеру"
                                })
                                .to_owned(),
                                Step::Autostart(
                                    address.clone(),
                                    info.id.clone(),
                                    (!autostart).then_some(app),
                                ),
                            ),
                            (self.tr("Закрыть").to_owned(), Step::Cancel),
                        ])
                        .collect(),
                    danger: false,
                });
            }
            TileAction::AddAddress | TileAction::Discover => {}
            _ => {
                let rows = self.rows();
                let address = rows[row].key.clone();
                if !address.is_empty() && self.hosts.saved.iter().any(|(_, a)| a == &address) {
                    self.host_menu(&address);
                }
            }
        }
    }

    pub(super) fn host_menu(&mut self, address: &str) {
        let name = self.host_name(address);
        let showing = self.hosts.show_hidden.contains(address);
        let mut actions = vec![
            (
                self.tr("Обновить каталог").to_owned(),
                Step::Refresh(address.to_owned()),
            ),
            (
                self.tr("Разбудить компьютер").to_owned(),
                Step::Wake(address.to_owned()),
            ),
            (
                self.tr("Переименовать…").to_owned(),
                Step::RenamePrompt(address.to_owned()),
            ),
            (
                self.tr(if showing {
                    "Не показывать скрытые"
                } else {
                    "Показывать скрытые приложения"
                })
                .to_owned(),
                Step::ShowHidden(address.to_owned(), !showing),
            ),
            (
                self.tr("Удалить компьютер и сопряжение…").to_owned(),
                Step::ForgetPrompt(address.to_owned()),
            ),
        ];
        if let Some(info) = self.info(address) {
            let sorted = self.prefs.is_sorted(&info.id);
            actions.insert(
                3,
                (
                    self.tr(if sorted {
                        "Порядок приложений как на хосте"
                    } else {
                        "Сортировать приложения по имени"
                    })
                    .to_owned(),
                    Step::Sort(address.to_owned(), info.id.clone(), !sorted),
                ),
            );
        }
        if self.info(address).is_some_and(|info| info.offers_sleep()) {
            let forget = actions.len() - 1;
            actions.insert(
                forget,
                (
                    self.tr("Усыпить компьютер…").to_owned(),
                    Step::SleepPrompt(address.to_owned()),
                ),
            );
        }
        if self.offers_restart(address) {
            let forget = actions.len() - 1;
            actions.insert(
                forget,
                (
                    self.tr("Перезагрузить компьютер…").to_owned(),
                    Step::RestartPrompt(address.to_owned()),
                ),
            );
        }
        actions.push((self.tr("Закрыть").to_owned(), Step::Cancel));
        self.show_sheet(SheetState {
            title: name.to_uppercase(),
            body: self.tile_menu_body(address),
            input: None,
            actions,
            danger: false,
        });
    }

    pub(super) fn tile_menu_body(&self, details: &str) -> String {
        if self.front.is_tv() {
            format!("{details}\n{}", self.tr("Удерживайте ОК — меню"))
        } else {
            details.to_owned()
        }
    }

    pub(super) fn prompt_address(&mut self) {
        self.show_sheet(SheetState {
            title: self.tr("ДОБАВИТЬ КОМПЬЮТЕР").to_owned(),
            body: self
                .tr("Адрес из VPN или панели компьютера, например 10.8.0.2. Порт указывать не нужно, если он стандартный (47989).")
                .to_owned(),
            input: Some((self.tr("Адрес компьютера").to_owned(), String::new())),
            actions: vec![
                (self.tr("Подключиться").to_owned(), Step::Open(String::new())),
                (self.tr("Отмена").to_owned(), Step::Cancel),
            ],
            danger: false,
        });
    }

    pub(super) fn confirm_end(&mut self, address: &str, expected: i32) {
        self.show_sheet(SheetState {
            title: self.tr("Завершить на компьютере?").to_owned(),
            body: self
                .tr("Игра будет закрыта на удалённом компьютере.")
                .to_owned(),
            input: None,
            actions: vec![
                (
                    self.tr("Подтвердить завершение").to_owned(),
                    Step::End(address.to_owned(), expected),
                ),
                (self.tr("Отмена").to_owned(), Step::Cancel),
            ],
            danger: true,
        });
    }

    pub(super) fn show_sheet(&mut self, sheet: SheetState) {
        let kind = match sheet.actions.first().map(|(_, step)| step) {
            Some(Step::Open(_)) if sheet.input.is_some() => "address",
            Some(Step::Refresh(_)) => "computer menu",
            Some(Step::Rename(_)) => "rename",
            Some(Step::Forget(_)) => "forget",
            Some(Step::Restart(_)) => "restart",
            Some(Step::Sleep(_)) => "sleep",
            _ => "other",
        };
        log::info!("Launcher dialog: {kind}");
        self.sheet_epoch = self.sheet_epoch.wrapping_add(1);
        self.sheet = Some(sheet);
        self.touch(dirty::SHEET);
    }

    pub fn sheet_action(&mut self, index: i32, input: &str) {
        let Some(sheet) = self.sheet.take() else {
            return;
        };
        self.wants_focus = true;
        self.touch(dirty::SHEET);
        let step = if index < 0 {
            Step::Cancel
        } else {
            match sheet.actions.get(index as usize) {
                Some((_, step)) => step.clone(),
                None => Step::Cancel,
            }
        };
        let input = input.trim();
        match step {
            Step::Cancel => {}
            Step::Open(address) if address.is_empty() => {
                if input.is_empty() {
                    self.show_sheet(sheet);
                } else {
                    self.send(Action::Open(input.to_owned()));
                }
            }
            Step::Open(address) | Step::Refresh(address) => {
                if let Some(catalog) = self.hosts.catalogs.get_mut(&address) {
                    catalog.fetched = None;
                }
                self.send(Action::Open(address));
            }
            Step::Switch {
                address,
                expected,
                app,
            } => self.send(Action::Switch(address, expected, app)),
            Step::TakeOver(address, app) => self.send(Action::TakeOver(address, app)),
            Step::End(address, expected) => self.send(Action::End(address, expected)),
            Step::Wake(address) => self.wake(address),
            Step::RenamePrompt(address) => self.prompt_rename(address),
            Step::Rename(address) => {
                if input.is_empty() {
                    self.show_sheet(sheet);
                } else {
                    self.send(Action::Rename(address, input.to_owned()));
                }
            }
            Step::Sort(address, host, sorted) => {
                self.send(Action::SetSorted(address, host, sorted));
            }
            Step::ShowHidden(address, show) => {
                if show {
                    self.hosts.show_hidden.insert(address);
                } else {
                    self.hosts.show_hidden.remove(&address);
                }
                self.touch(dirty::ROWS | dirty::FOCUS);
            }
            Step::RestartPrompt(address) => self.prompt_restart(address),
            Step::Restart(address) => self.send(Action::Restart(address)),
            Step::SleepPrompt(address) => self.prompt_sleep(address),
            Step::Sleep(address) => self.send(Action::Sleep(address)),
            Step::ForgetPrompt(address) => self.prompt_forget(address),
            Step::Forget(address) => {
                self.hosts.catalogs.remove(&address);
                self.hosts
                    .statuses
                    .retain(|status| status.address != address);
                self.send(Action::Forget(address));
            }
            Step::Hide(address, host, app, hidden) => {
                self.send(Action::SetHidden(address, host, app, hidden))
            }
            Step::Autostart(address, host, app) => {
                self.send(Action::SetAutostart(address, host, app))
            }
            Step::PresetPrompt(target) => self.prompt_preset(target),
            Step::AppPreset(target, preset) => self.send(Action::SetAppPreset(
                target.address,
                target.host_id,
                target.app,
                preset,
            )),
            Step::Front(key, target) => {
                if let Err(error) = self.front.app_action(&key, &target) {
                    self.notice = self.user_error(&error);
                }
                self.touch(dirty::STATUS);
            }
            Step::RetryStart => self.send(Action::RetryStart),
            Step::ResetSettings => self.send(Action::ResetSettings),
            Step::ResetProfilePrompt => self.prompt_profile_reset(),
            Step::ResetProfile => self.send(Action::ResetProfile),
        }
        self.normalize_focus();
    }

    fn prompt_rename(&mut self, address: String) {
        let name = self.host_name(&address);
        self.show_sheet(SheetState {
            title: self.tr("Имя компьютера").to_owned(),
            body: String::new(),
            input: Some((self.tr("Имя компьютера").to_owned(), name)),
            actions: vec![
                (self.tr("Сохранить").to_owned(), Step::Rename(address)),
                (self.tr("Отмена").to_owned(), Step::Cancel),
            ],
            danger: false,
        });
    }

    /// The host lets this paired client restart its computer.
    fn offers_restart(&self, address: &str) -> bool {
        self.info(address).is_some_and(|info| info.offers_restart())
    }

    fn prompt_restart(&mut self, address: String) {
        self.show_sheet(SheetState {
            title: format!("{} {}?", self.tr("Перезагрузить"), self.host_name(&address)),
            body: self
                .tr("Открытые программы закроются без сохранения. Компьютер будет недоступен, пока не загрузится.")
                .to_owned(),
            input: None,
            actions: vec![
                (
                    self.tr("Подтвердить перезагрузку").to_owned(),
                    Step::Restart(address),
                ),
                (self.tr("Отмена").to_owned(), Step::Cancel),
            ],
            danger: true,
        });
    }

    fn prompt_sleep(&mut self, address: String) {
        self.show_sheet(SheetState {
            title: self
                .tr("Усыпить {}?")
                .replace("{}", &self.host_name(&address)),
            body: self
                .tr("Открытые программы останутся как есть. Разбудить компьютер отсюда получится, только если на нём настроено пробуждение по сети.")
                .to_owned(),
            input: None,
            actions: vec![
                (
                    self.tr("Усыпить компьютер").to_owned(),
                    Step::Sleep(address),
                ),
                (self.tr("Отмена").to_owned(), Step::Cancel),
            ],
            danger: false,
        });
    }

    fn prompt_forget(&mut self, address: String) {
        self.show_sheet(SheetState {
            title: format!("{} {}?", self.tr("Удалить"), self.host_name(&address)),
            body: self
                .tr("Для следующего подключения потребуется повторное сопряжение.")
                .to_owned(),
            input: None,
            actions: vec![
                (
                    self.tr("Подтвердить удаление").to_owned(),
                    Step::Forget(address),
                ),
                (self.tr("Отмена").to_owned(), Step::Cancel),
            ],
            danger: true,
        });
    }

    /// Which stream profile an app starts with: the shared one or a preset of its own.
    fn prompt_preset(&mut self, target: AppTarget) {
        let current = self.prefs.app_preset(&target.host_id, target.app);
        let mark = |selected: bool| if selected { "● " } else { "" };
        let mut actions = vec![(
            format!(
                "{}{}",
                mark(current.is_none()),
                self.tr("Как в общем профиле")
            ),
            Step::AppPreset(target.clone(), None),
        )];
        for (index, name) in self.front.presets(self.language()).into_iter().enumerate() {
            actions.push((
                format!("{}{name}", mark(current == Some(index as i32))),
                Step::AppPreset(target.clone(), Some(index as i32)),
            ));
        }
        actions.push((self.tr("Отмена").to_owned(), Step::Cancel));
        self.show_sheet(SheetState {
            title: target.title.clone(),
            body: self
                .tr("С каким профилем запускать это приложение. Общий профиль задаётся на странице «Профили потока».")
                .to_owned(),
            input: None,
            actions,
            danger: false,
        });
    }

    fn prompt_profile_reset(&mut self) {
        self.show_sheet(SheetState {
            title: self.tr("Сбросить профиль?").to_owned(),
            body: self
                .tr("Все компьютеры придётся заново сопрячь по PIN. Копия старого профиля сохранится.")
                .to_owned(),
            input: None,
            actions: vec![
                (
                    self.tr("Подтвердить сброс профиля").to_owned(),
                    Step::ResetProfile,
                ),
                (self.tr("Отмена").to_owned(), Step::Cancel),
            ],
            danger: true,
        });
    }

    pub fn sheet_view(&self) -> Sheet {
        match &self.sheet {
            None => Sheet::default(),
            Some(sheet) => Sheet {
                visible: true,
                epoch: self.sheet_epoch,
                title: text(sheet.title.clone()),
                body: text(sheet.body.clone()),
                input_visible: sheet.input.is_some(),
                input_label: text(
                    sheet
                        .input
                        .as_ref()
                        .map(|(label, _)| label.clone())
                        .unwrap_or_default(),
                ),
                input_text: text(
                    sheet
                        .input
                        .as_ref()
                        .map(|(_, value)| value.clone())
                        .unwrap_or_default(),
                ),
                actions: model(
                    sheet
                        .actions
                        .iter()
                        .map(|(label, _)| text(label.clone()))
                        .collect(),
                ),
                danger: sheet.danger,
            },
        }
    }

    pub fn sheet_open(&self) -> bool {
        self.sheet.is_some()
    }
}
