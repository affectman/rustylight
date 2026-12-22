//! What the host sends during the streaming phase: media that came before the sinks took over,
//! feedback for the controllers, the extensions' messages and the end of the stream.
use super::session::Session;
use crate::media::video::Health;
use anyhow::{Result, anyhow};
use rustylight_app::{Client, Event as Packet, HostTermination, Input, Stream};
use std::time::{Duration, Instant};

/// How a pass over the host's packets ended.
pub(super) enum Drained {
    Idle,
    /// The app closed on the host: leave as after a normal disconnect, with nothing to resume.
    Ended,
    /// The connection is gone for this reason; the session can be resumed.
    Lost(String),
}

impl Session<'_> {
    /// Everything that arrived since the last pass, within a few milliseconds: a burst of audio
    /// and video does not wait one loop pass per packet, and input is polled again after it.
    /// A failure to send input (`input_failure`) is a lost connection like any other.
    pub(super) fn drain_packets(
        &mut self,
        client: &mut Client,
        mut input_failure: Option<anyhow::Error>,
    ) -> Result<Drained> {
        // No waiting here: the session loop sleeps in SDL's wait, which the stream wakes.
        let drain_until = Instant::now() + Duration::from_millis(4);
        loop {
            let mut packet = match input_failure.take() {
                Some(error) => Err(error),
                None => client.poll(Duration::ZERO),
            };
            if matches!(packet, Ok(None)) {
                return Ok(Drained::Idle);
            }
            if self.shell.options.hdr
                && let Ok(Some(Packet::HdrMode(mode))) = &packet
                && !mode.enabled
            {
                // The host's display left HDR mode: resume the session in SDR instead of ending it.
                self.shell.options.hdr = false;
                self.hdr_metadata = None;
                self.report.video_notice =
                    Some("Компьютер выключил HDR: поток продолжается в SDR.".into());
                self.shell
                    .extras
                    .notify("Компьютер выключил HDR: поток продолжается в SDR.".into());
                packet = Ok(Some(Packet::Error("HDR10 выключен на компьютере".into())));
            }
            let feedback =
                self.shell.controls.is_focused() || self.shell.settings.gamepad_unfocused;
            match packet {
                Ok(Some(Packet::Video(frame))) => {
                    match self.shell.decoder.push(frame) {
                        Health::Ok => {}
                        // Poll handles transport closure and session moves on the next iteration.
                        Health::RequestIdr => {
                            let _ = client.send(Input::Idr);
                        }
                        // The next pass of the loop reopens it.
                        Health::Reopen(_) => {}
                    }
                }
                // Packets that were queued before the audio sink took over.
                Ok(Some(Packet::Audio(packet))) => self.sound.play(&packet),
                Ok(Some(Packet::HdrMode(mode))) => {
                    if self.shell.options.hdr {
                        self.hdr_metadata = mode.metadata;
                        if let Err(error) = self.shell.decoder.set_hdr_metadata(mode.metadata) {
                            eprintln!("{error:#}");
                            self.report.video_notice = Some(error.to_string());
                        }
                    }
                }
                Ok(Some(Packet::GamepadRumble { slot, low, high })) if feedback => {
                    self.shell.pads.rumble(slot, low, high);
                }
                Ok(Some(Packet::GamepadTriggerRumble { slot, left, right })) if feedback => {
                    self.shell.pads.rumble_triggers(slot, left, right);
                }
                Ok(Some(Packet::GamepadRumble { .. } | Packet::GamepadTriggerRumble { .. })) => {}
                Ok(Some(Packet::GamepadMotionRequest {
                    slot,
                    sensor,
                    rate_hz,
                })) => self.shell.pads.request_motion(slot, sensor, rate_hz),
                Ok(Some(Packet::GamepadLed {
                    slot,
                    rgb: [red, green, blue],
                })) => self.shell.pads.led(slot, red, green, blue),
                Ok(Some(Packet::GamepadTriggerEffects { slot, left, right })) => {
                    self.shell.pads.trigger_effects(slot, left, right);
                }
                Ok(Some(Packet::Clipboard(text))) => self.shell.extras.host_clipboard(
                    &self.shell.stage.video,
                    text,
                    self.shell.controls.is_focused(),
                ),
                Ok(Some(Packet::Displays(list))) => self.shell.extras.displays(list),
                Ok(Some(Packet::HostCursor(cursor))) => self.shell.controls.host_cursor(cursor),
                // Counted in the stream metrics.
                Ok(Some(Packet::HostBitrate(_) | Packet::Latency(_))) => {}
                Ok(None) => {}
                Ok(Some(Packet::HostEnded(termination))) => {
                    self.shell.pads.stop_feedback();
                    self.shell.controls.connection_lost();
                    if termination == HostTermination::Graceful {
                        self.report.event("host_ended");
                        self.ended_by_host = true;
                        return Ok(Drained::Ended);
                    }
                    client.disconnect();
                    return Err(anyhow::Error::new(termination));
                }
                Ok(Some(Packet::SessionMoved)) => return Err(self.moved(client)),
                Ok(Some(Packet::Error(reason))) => return self.lost(client, reason),
                Err(error) => return self.lost(client, error.to_string()),
            }
            if Instant::now() >= drain_until {
                return Ok(Drained::Idle);
            }
        }
    }

    /// A broken connection is resumed, unless it broke because the session moved.
    fn lost(&mut self, client: &mut Client, reason: String) -> Result<Drained> {
        if client.stream().is_some_and(Stream::moved) {
            return Err(self.moved(client));
        }
        Ok(Drained::Lost(reason))
    }

    /// Another device continues the session: there is nothing to resume here.
    fn moved(&mut self, client: &mut Client) -> anyhow::Error {
        self.report.event("session_moved");
        self.shell.pads.stop_feedback();
        self.shell.controls.connection_lost();
        client.disconnect();
        anyhow!("Сеанс продолжен на другом устройстве")
    }
}
