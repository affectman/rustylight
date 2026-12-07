//! The settings and stream profile pages, delegated to the platform's `Front`.
use super::{Launcher, dirty};
use crate::backend::Action;
use crate::{Context, Front, SettingSection, StreamView};

impl Launcher {
    pub fn is_dirty(&self) -> bool {
        self.front.dirty()
    }

    /// A settings save is queued or running on the worker.
    pub fn is_saving(&self) -> bool {
        self.saving
    }

    /// Stores the draft as soon as it differs from what is saved; there is no Save button. One
    /// save runs at a time, in the background: what the user changes meanwhile is saved when it
    /// returns (`Update::SettingsSaved`), so dragging a slider does not queue a save per step.
    pub(super) fn autosave(&mut self) {
        if self.saving || !self.ready || !self.is_dirty() {
            return;
        }
        let job = match self.front.save() {
            Ok(job) => job,
            Err(error) => {
                self.notice = self.user_error(&error);
                self.touch(dirty::STATUS);
                return;
            }
        };
        if self.tx.send(Action::SaveSettings(job)).is_ok() {
            self.saving = true;
        } else {
            self.notice = self
                .tr("Служба приложения недоступна. Перезапустите Rustylight.")
                .into();
            self.touch(dirty::STATUS);
        }
    }

    pub(super) fn context<R>(&self, view: impl FnOnce(&dyn Front, &Context) -> R) -> R {
        let hosts = self.paired_infos();
        let cx = Context {
            language: self.language(),
            hosts: &hosts,
            sender: &self.sender,
        };
        view(self.front.as_ref(), &cx)
    }

    pub fn stream_view(&self) -> StreamView {
        self.context(|front, cx| front.stream(cx))
    }

    pub fn sections(&self) -> Vec<SettingSection> {
        self.context(|front, cx| front.sections(cx))
    }

    pub fn setting_action(&mut self, key: &str) {
        let hosts = self.paired_infos();
        let cx = Context {
            language: self.language(),
            hosts: &hosts,
            sender: &self.sender,
        };
        if let Err(error) = self.front.action(key, &cx) {
            self.notice = self.user_error(&error);
        }
        self.touch(dirty::SETTINGS | dirty::STATUS);
    }

    pub fn edit_settings(&mut self, edit: impl FnOnce(&mut dyn Front)) {
        let language = self.language();
        edit(self.front.as_mut());
        self.touch(if self.language() == language {
            dirty::SETTINGS
        } else {
            dirty::ALL
        });
        self.autosave();
    }
}
