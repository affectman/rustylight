//! Input waiting for the control thread.
//!
//! Continuous state (pointer motion, sticks and triggers, sensors, touch and pen moves) merges
//! into the waiting value of the same source; edges (keys, buttons, contacts) keep their order.
//! Pushing never blocks the caller, which is a UI or render thread: when the queue is full,
//! releases and controller state are still accepted so nothing stays held on the host, and new
//! presses and text are dropped and counted.
use crate::{ControlClosed, Input};
use std::{
    collections::VecDeque,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

enum Pending {
    Motion(i64, i64),
    Event(Input),
}

#[derive(Default)]
struct State {
    closed: bool,
    pending: VecDeque<Pending>,
}

/// How far back a new state looks for a waiting value of the same source.
const LOOKBACK: usize = 32;

pub(crate) struct InputQueue {
    capacity: usize,
    state: Mutex<State>,
    notify: OnceLock<Box<dyn Fn() + Send + Sync>>,
    dropped: AtomicU64,
}

/// Input that must reach the host even when the queue is full: releases and state that ends a
/// press. Presses, text and scrolling are not, so they are what a full queue drops.
fn must_deliver(event: &Input) -> bool {
    match event {
        Input::Key { down, .. } | Input::MouseButton { down, .. } => !down,
        Input::Touch { action, .. } | Input::GamepadTouch { action, .. } => *action != 1,
        Input::Pen(report) => report.action != 1,
        Input::Text(_)
        | Input::Utf8Text(_)
        | Input::Scroll(_)
        | Input::ScrollHorizontal(_)
        | Input::MouseMove { .. }
        | Input::MouseAbsolute { .. }
        | Input::Idr => false,
        Input::Gamepad { .. }
        | Input::GamepadSlot { .. }
        | Input::GamepadDisconnect
        | Input::GamepadSlotDisconnect(_)
        | Input::GamepadArrival { .. }
        | Input::GamepadBattery { .. }
        | Input::GamepadMotion { .. }
        | Input::ReleaseKeysAndButtons
        | Input::Reset => true,
    }
}

/// Merges `next` into a waiting event of the same source; `next` comes back when it cannot.
fn merge(pending: &mut VecDeque<Pending>, next: Input) -> Option<Input> {
    // Relative motion and absolute pointer and pen moves only merge with the newest entry, so a
    // click is never moved to a later pointer position.
    match (pending.back_mut(), &next) {
        (Some(Pending::Motion(x, y)), Input::MouseMove { i, j }) => {
            if let (Some(dx), Some(dy)) =
                (x.checked_add(i64::from(*i)), y.checked_add(i64::from(*j)))
            {
                (*x, *y) = (dx, dy);
                return None;
            }
            return Some(next);
        }
        (
            Some(Pending::Event(previous @ Input::MouseAbsolute { .. })),
            Input::MouseAbsolute { .. },
        ) => {
            *previous = next;
            return None;
        }
        (Some(Pending::Event(Input::Pen(previous))), Input::Pen(report))
            if matches!(report.action, 0 | 3)
                && previous.action == report.action
                && previous.tool == report.tool
                && previous.buttons == report.buttons =>
        {
            *previous = *report;
            return None;
        }
        _ => {}
    }
    merge_same_source(pending, next)
}

/// Controller and touch state merge with the newest waiting value of the same source, even
/// with other input after it. `next` comes back when nothing waits for its source.
fn merge_same_source(pending: &mut VecDeque<Pending>, next: Input) -> Option<Input> {
    for waiting in pending.iter_mut().rev().take(LOOKBACK) {
        let Pending::Event(waiting) = waiting else {
            continue;
        };
        match (waiting, &next) {
            (
                Input::GamepadSlot {
                    slot,
                    buttons,
                    lt,
                    rt,
                    lx,
                    ly,
                    rx,
                    ry,
                },
                Input::GamepadSlot {
                    slot: s,
                    buttons: b,
                    lt: l,
                    rt: r,
                    lx: x,
                    ly: y,
                    rx: u,
                    ry: v,
                },
            ) if slot == s => {
                if buttons != b {
                    return Some(next);
                }
                // Triggers are analog state, like the sticks.
                (*lt, *rt, *lx, *ly, *rx, *ry) = (*l, *r, *x, *y, *u, *v);
                return None;
            }
            (
                Input::Gamepad {
                    buttons,
                    lt,
                    rt,
                    lx,
                    ly,
                    rx,
                    ry,
                },
                Input::Gamepad {
                    buttons: b,
                    lt: l,
                    rt: r,
                    lx: x,
                    ly: y,
                    rx: u,
                    ry: v,
                },
            ) => {
                if buttons != b {
                    return Some(next);
                }
                (*lt, *rt, *lx, *ly, *rx, *ry) = (*l, *r, *x, *y, *u, *v);
                return None;
            }
            (
                Input::GamepadMotion { slot, sensor, axes },
                Input::GamepadMotion {
                    slot: s,
                    sensor: k,
                    axes: a,
                },
            ) if slot == s && sensor == k => {
                *axes = *a;
                return None;
            }
            (
                Input::Touch {
                    action,
                    pointer,
                    x,
                    y,
                    pressure,
                },
                Input::Touch {
                    action: next_action,
                    pointer: p,
                    x: nx,
                    y: ny,
                    pressure: np,
                },
            ) if pointer == p => {
                if *action != 3 || *next_action != 3 {
                    return Some(next);
                }
                (*x, *y, *pressure) = (*nx, *ny, *np);
                return None;
            }
            (
                Input::GamepadTouch {
                    slot,
                    action,
                    finger,
                    x,
                    y,
                    pressure,
                },
                Input::GamepadTouch {
                    slot: s,
                    action: next_action,
                    finger: f,
                    x: nx,
                    y: ny,
                    pressure: np,
                },
            ) if slot == s && finger == f => {
                if *action != 3 || *next_action != 3 {
                    return Some(next);
                }
                (*x, *y, *pressure) = (*nx, *ny, *np);
                return None;
            }
            // Anything that ends contact or the controller is an edge for its source.
            (Input::GamepadSlotDisconnect(slot), Input::GamepadSlot { slot: s, .. })
                if slot == s =>
            {
                return Some(next);
            }
            (Input::GamepadDisconnect | Input::Reset | Input::ReleaseKeysAndButtons, _) => {
                return Some(next);
            }
            _ => {}
        }
    }
    Some(next)
}

impl InputQueue {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            state: Mutex::default(),
            notify: OnceLock::new(),
            dropped: AtomicU64::new(0),
        }
    }

    /// Called after input is queued, to wake the control thread.
    pub fn set_notify(&self, notify: Box<dyn Fn() + Send + Sync>) {
        let _ = self.notify.set(notify);
    }

    /// Presses and text dropped because the queue was full.
    #[allow(dead_code)]
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub fn push(&self, event: Input) -> Result<(), ControlClosed> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.closed {
            return Err(ControlClosed);
        }
        if let Some(event) = merge(&mut state.pending, event) {
            let full = state.pending.len() >= self.capacity;
            // Releases may exceed the capacity, within a hard bound on memory.
            if full && (!must_deliver(&event) || state.pending.len() >= 2 * self.capacity) {
                drop(state);
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return Ok(());
            }
            state.pending.push_back(match event {
                Input::MouseMove { i, j } => Pending::Motion(i64::from(i), i64::from(j)),
                other => Pending::Event(other),
            });
        }
        drop(state);
        if let Some(notify) = self.notify.get() {
            notify();
        }
        Ok(())
    }

    pub fn pop(&self) -> Option<Input> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(Pending::Motion(x, y)) = state.pending.front_mut() {
            let delta = |n: i64| n.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
            let (i, j) = (delta(*x), delta(*y));
            *x -= i64::from(i);
            *y -= i64::from(j);
            if *x == 0 && *y == 0 {
                state.pending.pop_front();
            }
            return Some(Input::MouseMove { i, j });
        }
        match state.pending.pop_front()? {
            Pending::Event(event) => Some(event),
            Pending::Motion(..) => unreachable!("motion is handled above"),
        }
    }

    pub fn close(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.closed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(slot: u8, buttons: u32, rt: u8, lx: i16) -> Input {
        Input::GamepadSlot {
            slot,
            buttons,
            lt: 0,
            rt,
            lx,
            ly: 0,
            rx: 0,
            ry: 0,
        }
    }

    #[test]
    fn absolute_motion_replaces_only_motion_before_a_button_edge() {
        let q = InputQueue::new(3);
        let move_cursor = |x| Input::MouseAbsolute {
            x,
            y: 5,
            width: 640,
            height: 480,
        };
        q.push(move_cursor(10)).unwrap();
        q.push(move_cursor(20)).unwrap();
        q.push(Input::MouseButton {
            button: 1,
            down: true,
        })
        .unwrap();
        q.push(move_cursor(25)).unwrap();
        assert!(matches!(q.pop(), Some(Input::MouseAbsolute { x: 20, .. })));
        assert!(matches!(
            q.pop(),
            Some(Input::MouseButton {
                button: 1,
                down: true
            })
        ));
        assert!(matches!(q.pop(), Some(Input::MouseAbsolute { x: 25, .. })));
    }

    #[test]
    fn a_full_queue_never_blocks_keeps_releases_and_drops_new_presses() {
        let queue = InputQueue::new(2);
        queue.push(Input::MouseMove { i: 30000, j: 2 }).unwrap();
        queue.push(Input::MouseMove { i: 30000, j: -1 }).unwrap();
        queue
            .push(Input::Key {
                code: 65,
                down: true,
            })
            .unwrap();
        // Full: a new press goes, the release and the reset stay.
        queue
            .push(Input::MouseButton {
                button: 1,
                down: true,
            })
            .unwrap();
        queue
            .push(Input::Key {
                code: 65,
                down: false,
            })
            .unwrap();
        queue.push(Input::Reset).unwrap();
        assert_eq!(queue.dropped(), 1);
        assert!(matches!(
            queue.pop(),
            Some(Input::MouseMove { i: 32767, j: 1 })
        ));
        assert!(matches!(
            queue.pop(),
            Some(Input::MouseMove { i: 27233, j: 0 })
        ));
        assert!(matches!(
            queue.pop(),
            Some(Input::Key {
                code: 65,
                down: true
            })
        ));
        assert!(matches!(
            queue.pop(),
            Some(Input::Key {
                code: 65,
                down: false
            })
        ));
        assert!(matches!(queue.pop(), Some(Input::Reset)));
        assert!(queue.pop().is_none());
    }

    #[test]
    fn a_closed_queue_refuses_input() {
        let q = InputQueue::new(1);
        q.push(Input::Reset).unwrap();
        q.close();
        assert_eq!(q.push(Input::Reset), Err(ControlClosed));
    }

    #[test]
    fn sticks_coalesce_without_losing_gamepad_button_transitions() {
        let q = InputQueue::new(3);
        let pad = |buttons, lx| Input::Gamepad {
            buttons,
            lt: 0,
            rt: 0,
            lx,
            ly: 0,
            rx: 0,
            ry: 0,
        };
        q.push(pad(0, 1)).unwrap();
        q.push(pad(0, 2)).unwrap();
        q.push(pad(1, 3)).unwrap();
        q.push(pad(1, 4)).unwrap();
        q.push(pad(0, 5)).unwrap();
        for (buttons, lx) in [(0, 2), (1, 4), (0, 5)] {
            assert!(matches!(q.pop(),Some(Input::Gamepad{buttons:b,lx:x,..}) if x==lx&&b==buttons));
        }
    }

    #[test]
    fn triggers_sensors_and_slots_merge_per_source_across_other_input() {
        let q = InputQueue::new(16);
        let gyro = |slot, x| Input::GamepadMotion {
            slot,
            sensor: 2,
            axes: [x, 0., 0.],
        };
        q.push(slot(0, 0, 10, 1)).unwrap();
        q.push(gyro(0, 1.)).unwrap();
        q.push(slot(1, 0, 0, 7)).unwrap();
        // A moving trigger is analog state, not an edge.
        q.push(slot(0, 0, 200, 2)).unwrap();
        q.push(gyro(0, 2.)).unwrap();
        q.push(slot(1, 0, 0, 8)).unwrap();
        assert!(matches!(
            q.pop(),
            Some(Input::GamepadSlot {
                slot: 0,
                rt: 200,
                lx: 2,
                ..
            })
        ));
        assert!(matches!(q.pop(), Some(Input::GamepadMotion { axes: [x, ..], .. }) if x == 2.));
        assert!(matches!(
            q.pop(),
            Some(Input::GamepadSlot { slot: 1, lx: 8, .. })
        ));
        assert!(q.pop().is_none());
    }

    #[test]
    fn touch_moves_merge_per_pointer_but_not_across_contact_changes() {
        let q = InputQueue::new(16);
        let touch = |action, pointer, x| Input::Touch {
            action,
            pointer,
            x,
            y: 0.5,
            pressure: 1.,
        };
        q.push(touch(1, 1, 0.1)).unwrap();
        q.push(touch(3, 1, 0.2)).unwrap();
        q.push(touch(3, 2, 0.6)).unwrap();
        q.push(touch(3, 1, 0.3)).unwrap();
        q.push(touch(2, 1, 0.3)).unwrap();
        q.push(touch(3, 1, 0.4)).unwrap();
        let actions: Vec<_> = std::iter::from_fn(|| q.pop())
            .map(|input| match input {
                Input::Touch {
                    action, pointer, x, ..
                } => (action, pointer, x),
                _ => panic!("only touch was queued"),
            })
            .collect();
        assert_eq!(
            actions,
            [
                (1, 1, 0.1),
                (3, 1, 0.3),
                (3, 2, 0.6),
                (2, 1, 0.3),
                (3, 1, 0.4)
            ]
        );
    }

    #[test]
    fn a_disconnect_is_a_barrier_for_the_same_slot() {
        let q = InputQueue::new(16);
        q.push(slot(2, 0, 0, 1)).unwrap();
        q.push(Input::GamepadSlotDisconnect(2)).unwrap();
        q.push(slot(2, 0, 0, 5)).unwrap();
        assert!(matches!(q.pop(), Some(Input::GamepadSlot { lx: 1, .. })));
        assert!(matches!(q.pop(), Some(Input::GamepadSlotDisconnect(2))));
        assert!(matches!(q.pop(), Some(Input::GamepadSlot { lx: 5, .. })));
    }

    #[test]
    fn pushing_wakes_the_control_thread() {
        let q = InputQueue::new(4);
        let wakes = std::sync::Arc::new(AtomicU64::new(0));
        let counter = wakes.clone();
        q.set_notify(Box::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        }));
        q.push(Input::MouseMove { i: 1, j: 1 }).unwrap();
        q.push(Input::MouseMove { i: 1, j: 1 }).unwrap();
        assert_eq!(wakes.load(Ordering::Relaxed), 2);
    }
}
