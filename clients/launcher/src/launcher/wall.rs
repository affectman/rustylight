//! The home wall: the hero, a row of tiles for every computer, and the search over them.
use super::{Launcher, ROW_HERO, ROW_HOSTS, dirty, hosts::Catalog, text};
use crate::{Hero, HostRow, HostState, Page, Tile, TileKind};
use rustylight_app::{App, HostStatus, Info};
use slint::{Color, SharedString};

/// Where the user is on the home wall.
pub(crate) struct Wall {
    /// Row and column.
    pub(crate) focus: (i32, i32),
    pub(crate) scroll: f32,
    pub(crate) view_height: f32,
    pub(crate) compact: bool,
    pub(crate) inset_top: f32,
    /// Typed on the home wall: only apps whose name contains it are shown.
    pub(super) search: String,
}

impl Default for Wall {
    fn default() -> Self {
        Self {
            focus: (ROW_HERO, 0),
            scroll: 0.,
            view_height: 820.,
            compact: false,
            inset_top: 0.,
            search: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TileAction {
    Play {
        address: String,
        app: i32,
    },
    Pair(String),
    Wake(String),
    Manage(String),
    Connect(String),
    Retry(String),
    AddAddress,
    Discover,
    /// Nothing matched the search: activating clears it.
    ClearSearch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum HeroAction {
    Play { address: String, app: i32 },
    End(String, i32),
    AddAddress,
}

pub struct RowSpec {
    pub key: String,
    pub header: HostRow,
    pub tiles: Vec<(TileAction, Tile)>,
}

pub(super) struct HeroSpec {
    pub(super) view: Hero,
    pub(super) actions: Vec<HeroAction>,
}

pub(super) type Rgb = (u8, u8, u8);

/// Two-tone placeholder art from the title, stable between runs.
pub(super) fn tints(title: &str) -> (Color, Color) {
    const PALETTE: [(Rgb, Rgb); 6] = [
        ((0x2F, 0x5D, 0x7C), (0x0E, 0x18, 0x24)),
        ((0x7A, 0x1E, 0x5C), (0x12, 0x08, 0x18)),
        ((0x4E, 0x6E, 0x78), (0x13, 0x26, 0x2E)),
        ((0x3E, 0x7A, 0x5B), (0x13, 0x26, 0x20)),
        ((0x8A, 0x55, 0x24), (0x1E, 0x12, 0x0A)),
        ((0x4F, 0x5F, 0xC6), (0x0B, 0x14, 0x24)),
    ];
    let hash = title.bytes().fold(2166136261u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(16777619)
    });
    let ((r1, g1, b1), (r2, g2, b2)) = PALETTE[hash as usize % PALETTE.len()];
    (
        Color::from_rgb_u8(r1, g1, b1),
        Color::from_rgb_u8(r2, g2, b2),
    )
}

pub(super) fn mark(title: &str) -> SharedString {
    title
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_default()
        .into()
}

pub fn codec_names(modes: u32) -> String {
    let mut names = vec!["H.264"];
    if modes & (0x100 | 0x200) != 0 {
        names.push("HEVC");
    }
    if modes & (0x10000 | 0x20000) != 0 {
        names.push("AV1");
    }
    if modes & (0x200 | 0x20000) != 0 {
        names.push("HDR");
    }
    names.join(", ")
}

impl Launcher {
    pub fn profile_line(&self, info: Option<&Info>, app: Option<i32>) -> String {
        let preset = info
            .zip(app)
            .and_then(|(info, app)| self.prefs.app_preset(&info.id, app));
        self.front.subtitle(info, self.language(), preset)
    }

    pub(super) fn app_tile(
        &self,
        address: &str,
        app: &App,
        info: &Info,
        covers: Option<&Catalog>,
    ) -> Tile {
        let running = info.busy && info.current_game == app.id;
        let (a, b) = tints(&app.title);
        let cover = covers.and_then(|catalog| catalog.cover(app.id));
        let note = if running && info.session_elsewhere {
            self.tr("Идёт на другом устройстве. Запуск предложит продолжить здесь.")
                .to_owned()
        } else if running {
            self.tr("Идёт сейчас. Запуск продолжит сеанс.").to_owned()
        } else if info.busy && info.current_game > 0 {
            let current = self
                .app_title(address, info.current_game)
                .unwrap_or_else(|| self.tr("другое приложение").to_owned());
            format!(
                "{} «{current}». {}",
                self.tr("Сейчас идёт"),
                self.tr("Запуск спросит, закрыть ли его.")
            )
        } else if self.prefs.is_hidden(&info.id, app.id) {
            self.tr("Скрыто из каталога.").to_owned()
        } else {
            String::new()
        };
        Tile {
            kind: TileKind::App,
            app_id: app.id,
            title: text(app.title.clone()),
            mark: mark(&app.title),
            subtitle: text(self.profile_line(Some(info), Some(app.id))),
            note: text(note),
            cover: cover.cloned().unwrap_or_default(),
            has_cover: cover.is_some(),
            tint_a: a,
            tint_b: b,
            running,
        }
    }

    pub(super) fn action_tile(
        &self,
        kind: TileKind,
        title: &str,
        subtitle: &str,
        note: &str,
    ) -> Tile {
        Tile {
            kind,
            title: text(self.tr(title)),
            subtitle: text(self.tr(subtitle)),
            note: text(self.tr(note)),
            ..Tile::default()
        }
    }

    pub fn rows(&self) -> Vec<RowSpec> {
        let mut rows: Vec<_> = self
            .hosts()
            .into_iter()
            .filter_map(|(name, address)| self.host_row(&name, address))
            .collect();
        if !self.wall.search.is_empty() {
            if rows.is_empty() {
                rows.push(self.empty_search_row());
            }
            return rows;
        }
        rows.push(self.add_row());
        rows
    }

    /// The row of one computer: what is known about it and what can be done with it. `None`
    /// while a search matches none of its apps.
    fn host_row(&self, name: &str, address: String) -> Option<RowSpec> {
        let saved = self.hosts.saved.iter().any(|(_, known)| known == &address);
        let status = self.status(&address);
        let catalog = self.hosts.catalogs.get(&address);
        let mut tiles = Vec::new();
        let mut header = HostRow {
            address: text(address.clone()),
            name: text(name.to_uppercase()),
            detail: text(address.clone()),
            loading: catalog.is_some_and(|c| c.loading),
            ..HostRow::default()
        };
        match status {
            Some(HostStatus {
                info: Some(info), ..
            }) => {
                header.name = text(info.name.to_uppercase());
                header.capabilities = text(format!(
                    "{} · {}",
                    // Only Rustyshine announces its extensions or panel; any other host is
                    // a plain GameStream server.
                    if info.sunshine {
                        "Sunshine"
                    } else if info.extensions != 0 || info.panel.is_some() {
                        "Rustyshine"
                    } else {
                        "GameStream"
                    },
                    codec_names(info.codec_modes)
                ));
                if !info.paired {
                    header.state = HostState::Unpaired;
                    header.status = text(self.tr("Нужно сопряжение"));
                    tiles.push((
                        TileAction::Pair(address.clone()),
                        self.action_tile(
                            TileKind::Pair,
                            "Подключить",
                            "Покажем PIN для ввода на компьютере",
                            "Сопряжение делается один раз.",
                        ),
                    ));
                } else {
                    header.state = if info.busy {
                        HostState::Busy
                    } else {
                        HostState::Online
                    };
                    header.status = text(self.tr(if info.busy {
                        "Идёт сеанс"
                    } else {
                        "В сети"
                    }));
                    if let Some(catalog) = catalog {
                        tiles.extend(self.catalog_tiles(&address, info, catalog));
                    }
                }
            }
            Some(status) => {
                header.state = HostState::Offline;
                header.status = text(self.tr("Не в сети"));
                if let Some(error) = &status.error {
                    header.detail = text(format!("{address} · {error}"));
                }
                if saved {
                    tiles.push((
                        TileAction::Wake(address.clone()),
                        self.action_tile(
                            TileKind::Wake,
                            "Разбудить",
                            "Wake-on-LAN, обычно 10–30 секунд",
                            "Работает, если компьютер спит в той же сети.",
                        ),
                    ));
                }
                tiles.push((
                    TileAction::Retry(address.clone()),
                    self.action_tile(
                        TileKind::Retry,
                        "Проверить снова",
                        "Повторить подключение",
                        "",
                    ),
                ));
            }
            None if !saved => {
                header.state = HostState::Discovered;
                header.status = text(self.tr("Найден в сети"));
                tiles.push((
                    TileAction::Connect(address.clone()),
                    self.action_tile(
                        TileKind::Connect,
                        "Подключить",
                        "Найден автоматически в локальной сети",
                        "Понадобится один раз ввести PIN на компьютере.",
                    ),
                ));
            }
            None => {
                header.state = HostState::Checking;
                header.status = text(self.tr("Проверяем…"));
                header.loading = true;
            }
        }
        if saved {
            tiles.push((
                TileAction::Manage(address.clone()),
                self.action_tile(TileKind::Manage, "Управление", "Имя, каталог, удаление", ""),
            ));
        }
        if !self.wall.search.is_empty() {
            // While searching, a host shows only the apps that match, or not at all.
            tiles.retain(|(action, _)| matches!(action, TileAction::Play { .. }));
            if tiles.is_empty() {
                return None;
            }
            header.detail = text(format!(
                "{} «{}» · {}",
                self.tr("Поиск"),
                self.wall.search,
                self.tr("Esc — сбросить")
            ));
        }
        Some(RowSpec {
            key: address,
            header,
            tiles,
        })
    }

    /// The apps of a paired computer, as the search and its preferences show them, and what to
    /// do when its catalog did not load or is empty.
    fn catalog_tiles(
        &self,
        address: &str,
        info: &Info,
        catalog: &Catalog,
    ) -> Vec<(TileAction, Tile)> {
        let show_hidden = self.hosts.show_hidden.contains(address);
        let mut tiles = Vec::new();
        let mut apps: Vec<_> = catalog
            .apps
            .iter()
            .filter(|app| self.matches_search(&app.title))
            .collect();
        if self.prefs.is_sorted(&info.id) {
            apps.sort_by_cached_key(|app| app.title.to_lowercase());
        }
        for app in apps {
            if show_hidden || !self.prefs.is_hidden(&info.id, app.id) {
                tiles.push((
                    TileAction::Play {
                        address: address.to_owned(),
                        app: app.id,
                    },
                    self.app_tile(address, app, info, Some(catalog)),
                ));
            }
        }
        if let Some(error) = &catalog.error {
            tiles.push((
                TileAction::Retry(address.to_owned()),
                Tile {
                    note: text(error.clone()),
                    ..self.action_tile(
                        TileKind::Retry,
                        "Обновить каталог",
                        "Каталог не загрузился",
                        "",
                    )
                },
            ));
        } else if catalog.apps.is_empty() && !catalog.loading {
            tiles.push((
                TileAction::Retry(address.to_owned()),
                self.action_tile(
                    TileKind::Retry,
                    "Каталог пуст",
                    "Добавьте рабочий стол или игру в панели компьютера",
                    "",
                ),
            ));
        }
        tiles
    }

    /// Shown alone when the search matches nothing: activating it clears the search.
    fn empty_search_row(&self) -> RowSpec {
        RowSpec {
            key: String::new(),
            header: HostRow {
                name: text(self.tr("ПОИСК")),
                state: HostState::Discovered,
                detail: text(format!("«{}»", self.wall.search)),
                ..HostRow::default()
            },
            tiles: vec![(
                TileAction::ClearSearch,
                self.action_tile(
                    TileKind::Retry,
                    "Сбросить поиск",
                    "Ничего не найдено",
                    "Esc — сбросить",
                ),
            )],
        }
    }

    fn add_row(&self) -> RowSpec {
        RowSpec {
            key: String::new(),
            header: HostRow {
                name: text(self.tr("ДОБАВИТЬ КОМПЬЮТЕР")),
                state: HostState::Discovered,
                status: text(if self.polling.scan_shown {
                    self.tr("Ищем в локальной сети…")
                } else {
                    self.tr("Поиск в локальной сети")
                }),
                detail: text(self.tr("Через VPN — по адресу")),
                loading: self.polling.scan_shown,
                ..HostRow::default()
            },
            tiles: vec![
                (
                    TileAction::AddAddress,
                    self.action_tile(
                        TileKind::Add,
                        "Ввести адрес",
                        "Для VPN и других сетей",
                        "Адрес — тот, что показывает VPN или панель компьютера.",
                    ),
                ),
                (
                    TileAction::Discover,
                    self.action_tile(
                        TileKind::Discover,
                        "Искать снова",
                        "Автопоиск в локальной сети",
                        "",
                    ),
                ),
            ],
        }
    }

    pub(super) fn hero_spec(&self) -> HeroSpec {
        // A session that is running right now wins.
        for status in &self.hosts.statuses {
            if let Some(info) = &status.info
                && info.paired
                && info.busy
                && info.current_game > 0
            {
                let title = self
                    .app_title(&info.address, info.current_game)
                    .unwrap_or_else(|| self.tr("Сеанс на компьютере").to_owned());
                let cover = self
                    .hosts
                    .catalogs
                    .get(&info.address)
                    .and_then(|catalog| catalog.cover(info.current_game));
                let (a, b) = tints(&title);
                return HeroSpec {
                    view: Hero {
                        visible: true,
                        running: true,
                        title: text(title.to_uppercase()),
                        status: text(format!("{} · {}", self.tr("Идёт сеанс"), info.name)),
                        subtitle: text(self.profile_line(Some(info), Some(info.current_game))),
                        cover: cover.cloned().unwrap_or_default(),
                        has_cover: cover.is_some(),
                        tint_a: a,
                        tint_b: b,
                        primary: text(self.tr("Продолжить")),
                        secondary: text(self.tr("Завершить на компьютере…")),
                    },
                    actions: vec![
                        HeroAction::Play {
                            address: info.address.clone(),
                            app: info.current_game,
                        },
                        HeroAction::End(info.address.clone(), info.current_game),
                    ],
                };
            }
        }
        if let Some((address, app, _)) = &self.hosts.last
            && self.hosts.saved.iter().any(|(_, saved)| saved == address)
        {
            let title = self
                .app_title(address, *app)
                .unwrap_or_else(|| self.tr("Последний сеанс").to_owned());
            let cover = self.hosts.catalogs.get(address).and_then(|c| c.cover(*app));
            let (a, b) = tints(&title);
            return HeroSpec {
                view: Hero {
                    visible: true,
                    running: false,
                    title: text(title.to_uppercase()),
                    status: text(format!(
                        "{} · {}",
                        self.tr("Последний запуск"),
                        self.host_name(address)
                    )),
                    subtitle: text(self.profile_line(self.info(address), Some(*app))),
                    cover: cover.cloned().unwrap_or_default(),
                    has_cover: cover.is_some(),
                    tint_a: a,
                    tint_b: b,
                    primary: text(self.tr("Запустить снова")),
                    secondary: SharedString::new(),
                },
                actions: vec![HeroAction::Play {
                    address: address.clone(),
                    app: *app,
                }],
            };
        }
        if self.hosts().is_empty() {
            return HeroSpec {
                view: Hero {
                    visible: true,
                    running: false,
                    title: text(self.tr("НАЙДЁМ ВАШ КОМПЬЮТЕР")),
                    status: text(if self.polling.scan_shown {
                        self.tr("Ищем в локальной сети…")
                    } else {
                        self.tr("В локальной сети пока ничего")
                    }),
                    subtitle: text(self.tr(
                        "Rustylight показывает здесь экран вашего ПК. На компьютере должен работать Rustyshine или Sunshine.",
                    )),
                    tint_a: Color::from_rgb_u8(0x1B, 0x21, 0x30),
                    tint_b: Color::from_rgb_u8(0x0B, 0x0E, 0x13),
                    primary: text(self.tr("Ввести адрес")),
                    ..Hero::default()
                },
                actions: vec![HeroAction::AddAddress],
            };
        }
        HeroSpec {
            view: Hero::default(),
            actions: vec![],
        }
    }

    pub fn hero(&self) -> Hero {
        self.hero_spec().view
    }

    /// Keyboard on the home page. Returns false for keys the page does not use.
    /// The search typed on the home wall matches this app name.
    pub(super) fn matches_search(&self, title: &str) -> bool {
        self.wall.search.is_empty()
            || title
                .to_lowercase()
                .contains(&self.wall.search.to_lowercase())
    }

    /// Typing on the home wall searches the catalogs: letters and digits extend the search,
    /// Backspace shortens it, Escape clears it. A remote or a controller never types, so their
    /// navigation is the same as before.
    pub(super) fn search_key(&mut self, key: &str) -> bool {
        use slint::platform::Key;
        if self.page != Page::Home || self.sheet.is_some() {
            return false;
        }
        let is = |k: Key| SharedString::from(k).as_str() == key;
        if is(Key::Backspace) {
            if self.wall.search.pop().is_none() {
                return false;
            }
        } else if is(Key::Escape) {
            if self.wall.search.is_empty() {
                return false;
            }
            self.wall.search.clear();
        } else {
            let mut chars = key.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else {
                return false;
            };
            // Slint names special keys with control characters and private-use code points.
            if c.is_control()
                || ('\u{f700}'..='\u{f8ff}').contains(&c)
                || (c == ' ' && self.wall.search.is_empty())
            {
                return false;
            }
            self.wall.search.push(c);
        }
        self.wall.focus = (ROW_HOSTS, 0);
        self.normalize_focus();
        self.scroll_to_focus();
        self.touch(dirty::ROWS | dirty::FOCUS | dirty::STATUS);
        true
    }
}
