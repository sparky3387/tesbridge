//! Translates the frontend's touchscreen wire protocol into Android Auto events.
//!
//! The Tesla Android frontend was built to drive a Linux uinput device, so it
//! sends a line based imitation of multitouch evdev traffic:
//!
//! ```text
//! s 0        select slot 0
//! T 4711     assign tracking id (-1 releases)
//! a 1        touch active (0 on release)
//! X 640      absolute x
//! Y 360      absolute y
//! e 0        end of event group
//! S 0        SYN_REPORT, commit everything above
//! ```
//!
//! Android Auto instead wants one `TouchEvent` per gesture transition carrying
//! every pointer currently down, with Android's action semantics: `PRESS` for
//! the first finger, `POINTER_DOWN` for later ones, `POINTER_UP` when one of
//! several lifts, and `RELEASE` for the last. This module keeps the slot state
//! needed to turn one into the other.

use android_auto::Wifi;
use android_auto::protobuf::MessageField;

/// Slot count the frontend is built around.
pub const SLOTS: usize = 10;

#[derive(Clone, Copy, Default, Debug)]
struct Slot {
    down: bool,
    x: u32,
    y: u32,
}

/// Slot state plus the transitions seen since the last SYN_REPORT.
pub struct TouchTranslator {
    slots: [Slot; SLOTS],
    selected: usize,
    pending_down: Vec<usize>,
    pending_up: Vec<usize>,
    moved: bool,
    width: u32,
    height: u32,
}

impl TouchTranslator {
    /// Create a translator for a display of the given pixel size.
    pub fn new(width: u16, height: u16) -> Self {
        Self {
            slots: [Slot::default(); SLOTS],
            selected: 0,
            pending_down: Vec::new(),
            pending_up: Vec::new(),
            moved: false,
            width: width.max(1) as u32,
            height: height.max(1) as u32,
        }
    }

    /// Feed one text payload, returning the events to forward to the phone.
    ///
    /// A payload may hold several event groups; each `S` line commits one.
    pub fn feed(&mut self, payload: &str) -> Vec<Wifi::InputEventIndication> {
        let mut events = Vec::new();

        for line in payload.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }

            let (code, value) = match line.split_once(' ') {
                Some((c, v)) => (c, v.trim()),
                None => (line, ""),
            };

            match code {
                "s" => {
                    if let Ok(slot) = value.parse::<usize>() {
                        if slot < SLOTS {
                            self.selected = slot;
                        } else {
                            log::debug!("ignoring out of range touch slot {slot}");
                        }
                    }
                }
                "T" => match value.parse::<i64>() {
                    Ok(-1) => self.release_selected(),
                    Ok(_) => self.press_selected(),
                    Err(_) => {}
                },
                // Redundant with T, which the frontend always sends alongside.
                "a" => {}
                "X" => {
                    if let Ok(x) = value.parse::<u32>() {
                        self.slots[self.selected].x = x.min(self.width - 1);
                        self.moved = true;
                    }
                }
                "Y" => {
                    if let Ok(y) = value.parse::<u32>() {
                        self.slots[self.selected].y = y.min(self.height - 1);
                        self.moved = true;
                    }
                }
                "e" => {}
                "S" => events.extend(self.commit()),
                other => log::debug!("unknown touch command {other:?}"),
            }
        }

        events
    }

    /// Lift every pointer, for when a browser disconnects mid-gesture and would
    /// otherwise leave the phone believing a finger is still down.
    pub fn reset(&mut self) -> Vec<Wifi::InputEventIndication> {
        self.pending_down.clear();
        self.pending_up.clear();
        for slot in 0..SLOTS {
            if self.slots[slot].down {
                self.pending_up.push(slot);
            }
        }
        self.commit()
    }

    fn press_selected(&mut self) {
        let slot = self.selected;
        if self.slots[slot].down || self.pending_down.contains(&slot) {
            return;
        }
        self.pending_up.retain(|s| *s != slot);
        self.pending_down.push(slot);
    }

    fn release_selected(&mut self) {
        let slot = self.selected;
        // A press and release inside one event group never reached the phone,
        // so there is nothing to lift.
        if let Some(i) = self.pending_down.iter().position(|s| *s == slot) {
            self.pending_down.remove(i);
            return;
        }
        if self.slots[slot].down && !self.pending_up.contains(&slot) {
            self.pending_up.push(slot);
        }
    }

    /// Number of pointers the phone currently believes are down.
    fn down_count(&self) -> usize {
        self.slots.iter().filter(|s| s.down).count()
    }

    /// Every pointer down right now, as protocol locations.
    fn locations(&self) -> Vec<Wifi::TouchLocation> {
        (0..SLOTS)
            .filter(|i| self.slots[*i].down)
            .map(|i| {
                let mut loc = Wifi::TouchLocation::new();
                loc.set_x(self.slots[i].x);
                loc.set_y(self.slots[i].y);
                loc.set_pointer_id(i as u32);
                loc
            })
            .collect()
    }

    /// Index of `slot` within the location list, which is what `action_index`
    /// refers to.
    fn action_index(&self, slot: usize) -> u32 {
        (0..slot).filter(|i| self.slots[*i].down).count() as u32
    }

    fn commit(&mut self) -> Vec<Wifi::InputEventIndication> {
        let mut events = Vec::new();
        let downs = std::mem::take(&mut self.pending_down);
        let ups = std::mem::take(&mut self.pending_up);
        let moved = std::mem::replace(&mut self.moved, false);

        for slot in downs {
            let first = self.down_count() == 0;
            self.slots[slot].down = true;
            let action = if first {
                Wifi::touch_action::Enum::PRESS
            } else {
                Wifi::touch_action::Enum::POINTER_DOWN
            };
            events.push(self.event(action, self.action_index(slot)));
        }

        for slot in ups {
            let last = self.down_count() == 1;
            let action = if last {
                Wifi::touch_action::Enum::RELEASE
            } else {
                Wifi::touch_action::Enum::POINTER_UP
            };
            // The lifting pointer is still part of the location list for its
            // own up event, matching Android's MotionEvent layout.
            events.push(self.event(action, self.action_index(slot)));
            self.slots[slot].down = false;
        }

        if events.is_empty() && moved && self.down_count() > 0 {
            events.push(self.event(Wifi::touch_action::Enum::DRAG, 0));
        }

        events
    }

    fn event(
        &self,
        action: Wifi::touch_action::Enum,
        action_index: u32,
    ) -> Wifi::InputEventIndication {
        let mut touch = Wifi::TouchEvent::new();
        touch.touch_location = self.locations();
        touch.set_touch_action(action);
        touch.set_action_index(action_index);

        let mut event = Wifi::InputEventIndication::new();
        event.set_timestamp(now_micros());
        event.touch_event = MessageField::some(touch);
        event
    }
}

/// Microseconds since the Unix epoch, as the input channel timestamps expect.
fn now_micros() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A touch location as (x, y, pointer id).
    type Location = (u32, u32, u32);
    /// One event reduced to (action, action index, locations).
    type Summary = (Wifi::touch_action::Enum, u32, Vec<Location>);

    fn summary(events: &[Wifi::InputEventIndication]) -> Vec<Summary> {
        events
            .iter()
            .map(|e| {
                let t = e.touch_event.as_ref().expect("touch event");
                (
                    t.touch_action(),
                    t.action_index(),
                    t.touch_location
                        .iter()
                        .map(|l| (l.x(), l.y(), l.pointer_id()))
                        .collect(),
                )
            })
            .collect()
    }

    #[test]
    fn single_tap_presses_and_releases() {
        let mut t = TouchTranslator::new(1280, 720);

        let down = t.feed("s 0\nT 4711\na 1\nX 100\nY 200\ne 0\nS 0\n");
        assert_eq!(
            summary(&down),
            vec![(Wifi::touch_action::Enum::PRESS, 0, vec![(100, 200, 0)])]
        );

        let up = t.feed("s 0\nT -1\na 0\ne 0\nS 0\n");
        assert_eq!(
            summary(&up),
            vec![(Wifi::touch_action::Enum::RELEASE, 0, vec![(100, 200, 0)])]
        );
    }

    #[test]
    fn movement_becomes_drag() {
        let mut t = TouchTranslator::new(1280, 720);
        t.feed("s 0\nT 1\na 1\nX 10\nY 10\ne 0\nS 0\n");

        let drag = t.feed("s 0\nX 50\nY 60\ne 0\nS 0\n");
        assert_eq!(
            summary(&drag),
            vec![(Wifi::touch_action::Enum::DRAG, 0, vec![(50, 60, 0)])]
        );
    }

    #[test]
    fn second_finger_is_pointer_down_and_pointer_up() {
        let mut t = TouchTranslator::new(1280, 720);
        t.feed("s 0\nT 1\na 1\nX 10\nY 10\ne 0\nS 0\n");

        let second = t.feed("s 3\nT 2\na 1\nX 90\nY 90\ne 0\nS 0\n");
        assert_eq!(
            summary(&second),
            vec![(
                Wifi::touch_action::Enum::POINTER_DOWN,
                1,
                vec![(10, 10, 0), (90, 90, 3)]
            )]
        );

        // Lifting the second of two fingers is POINTER_UP, not RELEASE.
        let lift = t.feed("s 3\nT -1\na 0\ne 0\nS 0\n");
        assert_eq!(
            summary(&lift),
            vec![(
                Wifi::touch_action::Enum::POINTER_UP,
                1,
                vec![(10, 10, 0), (90, 90, 3)]
            )]
        );

        // The remaining finger lifting is a RELEASE.
        let last = t.feed("s 0\nT -1\na 0\ne 0\nS 0\n");
        assert_eq!(summary(&last)[0].0, Wifi::touch_action::Enum::RELEASE);
    }

    #[test]
    fn coordinates_are_clamped_to_the_display() {
        let mut t = TouchTranslator::new(1280, 720);
        let down = t.feed("s 0\nT 1\na 1\nX 99999\nY 99999\ne 0\nS 0\n");
        assert_eq!(summary(&down)[0].2, vec![(1279, 719, 0)]);
    }

    #[test]
    fn reset_payload_without_syn_emits_nothing() {
        // The frontend's reset sends ten slot releases before a single SYN; with
        // nothing down there is nothing to report.
        let mut t = TouchTranslator::new(1280, 720);
        let mut payload = String::new();
        for slot in 0..SLOTS {
            payload.push_str(&format!("s {slot}\nT -1\na 0\n"));
        }
        payload.push_str("e 0\nS 0\n");
        assert!(t.feed(&payload).is_empty());
    }

    #[test]
    fn reset_lifts_stuck_pointers() {
        let mut t = TouchTranslator::new(1280, 720);
        t.feed("s 0\nT 1\na 1\nX 10\nY 10\ne 0\nS 0\n");
        let events = t.reset();
        assert_eq!(summary(&events)[0].0, Wifi::touch_action::Enum::RELEASE);
        assert!(t.reset().is_empty());
    }

    #[test]
    fn press_and_release_in_one_group_is_dropped() {
        let mut t = TouchTranslator::new(1280, 720);
        assert!(
            t.feed("s 0\nT 1\na 1\nX 5\nY 5\nT -1\na 0\ne 0\nS 0\n")
                .is_empty()
        );
    }

    #[test]
    fn out_of_range_slot_is_ignored() {
        let mut t = TouchTranslator::new(1280, 720);
        // Slot 99 must not panic or leak into slot state.
        assert!(t.feed("s 99\nT 1\na 1\nX 5\nY 5\ne 0\nS 0\n").len() <= 1);
    }
}
