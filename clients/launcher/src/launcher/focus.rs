//! Focus and scrolling on the wall, driven by keys and the controller.
use super::{Command, Launcher, ROW_HERO, ROW_HOSTS, ROW_NAV, dirty, wall::TileAction};
use crate::Page;
use slint::SharedString;

// Geometry mirrored from ui/theme.slint (Adapt) and ui/wall.slint, used to scroll the focused
// row into view.
pub(super) const ROW_SPACING: f32 = 34.;

pub(super) const ROW_HEIGHT: f32 = 44. + 14. + 262.;

pub(super) const BOTTOM_PADDING: f32 = 130.;

impl Launcher {
    pub(super) fn row_lengths(&self) -> Vec<usize> {
        let mut lengths = vec![3, self.hero_spec().actions.len()];
        lengths.extend(self.rows().iter().map(|row| row.tiles.len()));
        lengths
    }

    pub(super) fn first_content_row(lengths: &[usize]) -> i32 {
        lengths
            .iter()
            .enumerate()
            .skip(ROW_HERO as usize)
            .find(|(_, len)| **len > 0)
            .map_or(ROW_NAV, |(index, _)| index as i32)
    }

    pub fn normalize_focus(&mut self) {
        let lengths = self.row_lengths();
        let (mut row, mut col) = self.wall.focus;
        if row < 0 || row as usize >= lengths.len() || lengths[row as usize] == 0 {
            row = Self::first_content_row(&lengths);
            col = 0;
        }
        col = col.clamp(0, lengths[row as usize].saturating_sub(1) as i32);
        if (row, col) != self.wall.focus {
            self.wall.focus = (row, col);
            self.touch(dirty::FOCUS);
        }
    }

    pub(super) fn focus_host(&mut self, address: &str) {
        if let Some(index) = self.rows().iter().position(|row| row.key == address) {
            self.wall.focus = (ROW_HOSTS + index as i32, 0);
            self.scroll_to_focus();
            self.touch(dirty::FOCUS);
        }
    }

    pub fn set_hover(&mut self, row: i32, col: i32) {
        if self.sheet.is_none() && (row, col) != self.wall.focus {
            self.wall.focus = (row, col);
            self.touch(dirty::FOCUS);
        }
    }

    /// Height of the area under the top bar (`Adapt.top`) and of the hero.
    pub(super) fn top(&self) -> f32 {
        self.wall.inset_top + if self.wall.compact { 76. } else { 96. }
    }

    pub(super) fn first_height(&self) -> f32 {
        if self.hero_spec().view.visible {
            self.top() + if self.wall.compact { 300. } else { 364. }
        } else {
            self.top()
        }
    }

    pub(super) fn content_height(&self, rows: usize) -> f32 {
        let first = self.first_height();
        first + rows as f32 * (ROW_SPACING + ROW_HEIGHT) + BOTTOM_PADDING
    }

    pub(super) fn scroll_to_focus(&mut self) {
        let rows = self.rows().len();
        let target = if self.wall.focus.0 >= ROW_HOSTS {
            let first = self.first_height();
            let top = first
                + ROW_SPACING
                + (self.wall.focus.0 - ROW_HOSTS) as f32 * (ROW_SPACING + ROW_HEIGHT);
            let limit = (self.content_height(rows) - self.wall.view_height).max(0.);
            (top - self.top() - 24.).clamp(0., limit)
        } else {
            0.
        };
        if (-target - self.wall.scroll).abs() > 0.5 {
            self.wall.scroll = -target;
            self.touch(dirty::SCROLL);
        }
    }

    pub(super) fn move_focus(&mut self, command: Command) {
        if self.sheet_open() {
            return;
        }
        let lengths = self.row_lengths();
        let (mut row, mut col) = self.wall.focus;
        match command {
            Command::Up => {
                if let Some(previous) = (0..row).rev().find(|r| lengths[*r as usize] > 0) {
                    row = previous;
                }
            }
            Command::Down => {
                if let Some(next) =
                    (row + 1..lengths.len() as i32).find(|r| lengths[*r as usize] > 0)
                {
                    row = next;
                }
            }
            Command::Left => col -= 1,
            Command::Right => col += 1,
            _ => {}
        }
        col = col.clamp(0, lengths[row as usize].saturating_sub(1) as i32);
        if (row, col) != self.wall.focus {
            self.wall.focus = (row, col);
            self.scroll_to_focus();
            self.touch(dirty::FOCUS);
        }
    }

    pub(super) fn focused_tile(&self) -> Option<(usize, TileAction)> {
        let (row, col) = self.wall.focus;
        if row < ROW_HOSTS {
            return None;
        }
        let rows = self.rows();
        let spec = rows.get((row - ROW_HOSTS) as usize)?;
        spec.tiles
            .get(col as usize)
            .map(|(action, _)| ((row - ROW_HOSTS) as usize, action.clone()))
    }

    pub fn nav_key(&mut self, key: &str) -> bool {
        use slint::platform::Key;
        if self.search_key(key) {
            return true;
        }
        let is = |k: Key| SharedString::from(k).as_str() == key;
        let command = if is(Key::UpArrow) || is(Key::Backtab) {
            Command::Up
        } else if is(Key::DownArrow) || is(Key::Tab) {
            Command::Down
        } else if is(Key::LeftArrow) {
            Command::Left
        } else if is(Key::RightArrow) {
            Command::Right
        } else if is(Key::Return) || key == " " {
            Command::Accept
        } else if is(Key::Escape) {
            return self.back();
        } else if is(Key::Menu) || is(Key::F10) {
            Command::Menu
        } else if is(Key::F5) {
            Command::Refresh
        } else if is(Key::PageUp) {
            Command::PreviousPage
        } else if is(Key::PageDown) {
            Command::NextPage
        } else {
            return false;
        };
        self.command(command);
        true
    }

    /// Commands from the home page keys and from the controller.
    pub fn command(&mut self, command: Command) {
        match command {
            Command::Up | Command::Down | Command::Left | Command::Right => {
                self.move_focus(command)
            }
            Command::Accept => self.activate(),
            Command::Back => {
                self.back();
            }
            Command::Menu => self.menu(),
            Command::Refresh => {
                self.scan_requested();
                self.polling.last_check = None;
            }
            Command::PreviousPage | Command::NextPage => {
                let order = [Page::Home, Page::Profiles, Page::Settings];
                let index = order
                    .iter()
                    .position(|page| *page == self.page)
                    .unwrap_or(0) as i32;
                let next =
                    (index + if command == Command::NextPage { 1 } else { -1 }).rem_euclid(3);
                self.go(order[next as usize]);
            }
        }
    }
}
