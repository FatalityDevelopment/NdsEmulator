//! The event scheduler. Time is counted in ARM9 cycles (67.03 MHz); one
//! ARM7 or system-bus cycle is two of them.
//!
//! Devices never run per instruction: they schedule an event for the moment
//! something happens (a scanline phase, a timer overflow) and compute
//! anything in between from the current time when the CPU asks.

/// ARM9 cycles per second.
pub const ARM9_CLOCK: u64 = 67_027_964;

/// Something that happens at a scheduled time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The LCD enters HBlank on the current line.
    HBlank,
    /// The LCD finishes a line.
    LineEnd,
    /// ARM9 timer `n` overflows.
    Timer9(u8),
    /// ARM7 timer `n` overflows.
    Timer7(u8),
    /// The sound processor makes an output sample.
    Sound,
    /// The cartridge has the next word of a ROM transfer ready.
    CartWord,
}

/// Pending events, at most one of each kind. The list is short (a handful
/// of entries), so a linear scan beats a heap.
#[derive(Clone, Debug, Default)]
pub struct Scheduler {
    now: u64,
    events: Vec<(u64, Event)>,
    next: u64,
}

impl Scheduler {
    /// An empty scheduler at time 0.
    #[must_use]
    pub fn new() -> Self {
        Self { now: 0, events: Vec::with_capacity(16), next: u64::MAX }
    }

    /// The current time.
    #[inline]
    #[must_use]
    pub fn now(&self) -> u64 {
        self.now
    }

    /// Moves the clock. The run loop sets it to each CPU's time before that
    /// CPU's instructions, so devices read the exact time of an access.
    #[inline]
    pub(crate) fn set_now(&mut self, now: u64) {
        self.now = now;
    }

    /// The time of the earliest pending event (`u64::MAX` when none).
    #[inline]
    #[must_use]
    pub fn next_time(&self) -> u64 {
        self.next
    }

    /// Schedules `event` at `time`, replacing a pending event of that kind.
    pub fn schedule(&mut self, event: Event, time: u64) {
        match self.events.iter_mut().find(|(_, e)| *e == event) {
            Some(slot) => slot.0 = time,
            None => self.events.push((time, event)),
        }
        self.recompute();
    }

    /// Schedules `event` `delay` cycles from now.
    pub fn schedule_in(&mut self, event: Event, delay: u64) {
        self.schedule(event, self.now + delay);
    }

    /// Removes a pending event.
    pub fn cancel(&mut self, event: Event) {
        self.events.retain(|(_, e)| *e != event);
        self.recompute();
    }

    /// When `event` is due, if it is pending.
    #[must_use]
    pub fn time_of(&self, event: Event) -> Option<u64> {
        self.events.iter().find(|(_, e)| *e == event).map(|&(t, _)| t)
    }

    /// Takes the earliest event due at or before `time`, with the time it
    /// was due.
    pub(crate) fn pop_due(&mut self, time: u64) -> Option<(u64, Event)> {
        if self.next > time {
            return None;
        }
        let index = self.events.iter().enumerate().min_by_key(|(_, (t, _))| *t)?.0;
        let (at, event) = self.events.swap_remove(index);
        self.recompute();
        Some((at, event))
    }

    fn recompute(&mut self) {
        self.next = self.events.iter().map(|&(t, _)| t).min().unwrap_or(u64::MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::{Event, Scheduler};

    #[test]
    fn events_come_out_in_time_order_and_replace_their_kind() {
        let mut s = Scheduler::new();
        s.schedule(Event::LineEnd, 50);
        s.schedule(Event::HBlank, 30);
        s.schedule(Event::Timer9(0), 10);
        s.schedule(Event::Timer9(0), 40);
        assert_eq!(s.next_time(), 30);
        assert_eq!(s.pop_due(100), Some((30, Event::HBlank)));
        assert_eq!(s.pop_due(100), Some((40, Event::Timer9(0))));
        assert_eq!(s.pop_due(45), None);
        s.cancel(Event::LineEnd);
        assert_eq!(s.next_time(), u64::MAX);
    }
}
