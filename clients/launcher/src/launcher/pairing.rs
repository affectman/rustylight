//! The pairing page: the PIN, the wait for the host and how it ends.
use super::{Launcher, dirty, model, text};
use crate::backend::Action;
use crate::{Page, PairView};
use rustylight_app::Info;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct Pairing {
    pub(super) info: Info,
    pub(super) pin: String,
    pub(super) waiting: bool,
    pub(super) error: String,
    /// Tells the worker to stop waiting for the PIN.
    pub(super) cancelled: Arc<AtomicBool>,
}

impl Launcher {
    pub(super) fn start_pairing(&mut self, info: Info) {
        let pin = format!("{:04}", rand::random_range(0..10000));
        let address = info.address.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        self.pairing = Some(Pairing {
            info,
            pin: pin.clone(),
            waiting: true,
            error: String::new(),
            cancelled: cancelled.clone(),
        });
        self.page = Page::Pair;
        self.sheet = None;
        self.wants_focus = true;
        self.send(Action::Pair {
            address,
            pin,
            cancelled,
        });
        self.touch(dirty::PAGE | dirty::PAIR | dirty::SHEET);
    }

    /// The user left the PIN page: the worker stops waiting, and its "cancelled" answer is not
    /// shown as an error.
    pub(super) fn cancel_pairing(&mut self) {
        if let Some(pairing) = self.pairing.take()
            && pairing.waiting
        {
            pairing.cancelled.store(true, Ordering::Release);
            self.pairing_cancelled = true;
        }
    }

    pub fn renew_pin(&mut self) {
        if self.busy.is_some() {
            return;
        }
        if let Some(pairing) = self.pairing.take() {
            self.start_pairing(pairing.info);
        }
    }

    pub fn pair_view(&self) -> PairView {
        match &self.pairing {
            None => PairView::default(),
            Some(pairing) => {
                let qr = pairing
                    .info
                    .panel
                    .as_deref()
                    .filter(|_| pairing.waiting)
                    .and_then(|panel| {
                        crate::qr::image(&format!("{panel}/#/pair?pin={}", pairing.pin))
                    });
                PairView {
                    host: text(pairing.info.name.clone()),
                    address: text(pairing.info.address.clone()),
                    digits: model(pairing.pin.chars().map(|c| text(c.to_string())).collect()),
                    waiting: pairing.waiting,
                    error: text(pairing.error.clone()),
                    has_qr: qr.is_some(),
                    qr: qr.unwrap_or_default(),
                }
            }
        }
    }
}
