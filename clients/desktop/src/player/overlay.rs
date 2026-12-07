use crate::media::video::Decoder;
use anyhow::{Result, ensure};
use sdl2::video::Window;
use std::{
    ffi::{CString, c_char, c_void},
    ptr::NonNull,
};

unsafe extern "C" {
    fn rl_overlay_open(view: *mut c_void, out: *mut *mut c_void) -> i32;
    fn rl_overlay_text(overlay: *mut c_void, text: *const c_char) -> i32;
    fn rl_overlay_visible(overlay: *mut c_void, visible: i32) -> i32;
    fn rl_overlay_close(overlay: *mut c_void);
}

/// The metrics panel and notices over the stream. The decoder's swap chain draws them where it
/// can (Windows, SDR): a window above it would make DWM compose the stream, a frame later, for
/// as long as the panel shows, and notices come exactly when the network is bad. Elsewhere it is
/// a native window or view above the video.
#[derive(Default)]
pub struct Overlay {
    panel: Option<Panel>,
    failed: bool,
    /// The decoder that draws the text, and the text it has.
    drawn: Option<(u64, String)>,
}

impl Overlay {
    pub fn update(
        &mut self,
        window: &Window,
        decoder: &Decoder,
        notice: Option<&str>,
        metrics: Option<&str>,
    ) {
        if decoder.draws_overlay() {
            // A window from an HDR decoder before this one goes.
            self.panel = None;
            let text = compose(notice, metrics);
            if self.needs_sending(decoder.id(), &text) {
                decoder.set_overlay(&text);
                self.drawn = Some((decoder.id(), text));
            }
            return;
        }
        self.drawn = None;
        if !self.failed
            && let Err(error) = Panel::update(&mut self.panel, window, notice, metrics)
        {
            self.failed = true;
            self.panel = None;
            eprintln!("Панель метрик недоступна: {error:#}");
        }
    }
}

impl Overlay {
    /// A reopened decoder has not seen the text yet.
    fn needs_sending(&self, decoder: u64, text: &str) -> bool {
        self.drawn
            .as_ref()
            .is_none_or(|(id, drawn)| *id != decoder || drawn != text)
    }
}

fn compose(notice: Option<&str>, metrics: Option<&str>) -> String {
    match (notice, metrics) {
        (Some(notice), Some(metrics)) => format!("{notice}\n\n{metrics}"),
        (Some(text), None) | (None, Some(text)) => text.to_owned(),
        (None, None) => String::new(),
    }
}

struct Panel {
    ptr: NonNull<c_void>,
    _window: Window,
    content: Content,
}

#[derive(Default)]
struct Content {
    notice: Option<String>,
    metrics: Option<String>,
}

impl Content {
    fn update(&mut self, notice: Option<&str>, metrics: Option<&str>) -> Option<(String, bool)> {
        if self.notice.as_deref() == notice && self.metrics.as_deref() == metrics {
            return None;
        }
        let was_visible = self.notice.is_some() || self.metrics.is_some();
        self.notice = notice.map(str::to_owned);
        self.metrics = metrics.map(str::to_owned);
        let visible = notice.is_some() || metrics.is_some();
        Some((compose(notice, metrics), was_visible != visible))
    }
}

impl Panel {
    fn update(
        panel: &mut Option<Self>,
        window: &Window,
        notice: Option<&str>,
        metrics: Option<&str>,
    ) -> Result<()> {
        let visible = notice.is_some() || metrics.is_some();
        if panel.is_none() && visible {
            *panel = Some(Self::open(window)?);
        }
        if let Some(panel) = panel
            && let Some((text, visibility_changed)) = panel.content.update(notice, metrics)
        {
            if visible {
                panel.text(&text)?;
            }
            if visibility_changed {
                panel.visible(visible)?;
            }
        }
        Ok(())
    }

    fn open(window: &Window) -> Result<Self> {
        let view = crate::media::video::native_view(window)?;
        let mut pointer = std::ptr::null_mut();
        // SAFETY: SDL's main thread owns the view, the out pointer is writable,
        // and this object retains the Window until after native teardown.
        let status = unsafe { rl_overlay_open(view, &mut pointer) };
        ensure!(
            status == 0,
            "Не удалось создать панель метрик (0x{status:08x})"
        );
        Ok(Self {
            ptr: NonNull::new(pointer)
                .ok_or_else(|| anyhow::anyhow!("Не создана панель метрик"))?,
            _window: window.clone(),
            content: Content::default(),
        })
    }

    fn text(&mut self, text: &str) -> Result<()> {
        let text = CString::new(text.replace('\0', "�"))?;
        // SAFETY: The live overlay is owned here. The native function copies
        // the null-terminated UTF-8 string synchronously on the SDL main thread.
        let status = unsafe { rl_overlay_text(self.ptr.as_ptr(), text.as_ptr()) };
        ensure!(status == 0, "Не удалось обновить метрики (0x{status:08x})");
        Ok(())
    }

    fn visible(&mut self, visible: bool) -> Result<()> {
        // SAFETY: The overlay and its retained parent Window are live on their creating thread.
        let status = unsafe { rl_overlay_visible(self.ptr.as_ptr(), i32::from(visible)) };
        ensure!(
            status == 0,
            "Не удалось показать панель метрик (0x{status:08x})"
        );
        Ok(())
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        // SAFETY: This is the unique opaque owner. Native teardown completes
        // before the retained Window is released, on the SDL main thread.
        unsafe {
            rl_overlay_close(self.ptr.as_ptr());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Content;

    #[test]
    fn a_reopened_decoder_gets_the_text_again() {
        let mut overlay = super::Overlay::default();
        assert!(overlay.needs_sending(1, ""));
        overlay.drawn = Some((1, "metrics".into()));
        assert!(!overlay.needs_sending(1, "metrics"));
        assert!(overlay.needs_sending(1, "metrics and a notice"));
        assert!(overlay.needs_sending(2, "metrics"));
    }

    #[test]
    fn publishes_only_changes_in_notice_or_metrics() {
        let mut content = Content::default();
        assert_eq!(content.update(None, None), None);
        assert_eq!(
            content.update(Some("notice"), None),
            Some(("notice".into(), true))
        );
        assert_eq!(content.update(Some("notice"), None), None);
        assert_eq!(
            content.update(Some("notice"), Some("metrics")),
            Some(("notice\n\nmetrics".into(), false))
        );
        assert_eq!(
            content.update(None, Some("metrics")),
            Some(("metrics".into(), false))
        );
        assert_eq!(content.update(None, None), Some((String::new(), true)));
    }
}
