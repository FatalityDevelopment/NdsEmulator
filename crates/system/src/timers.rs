//! The four timers of one CPU.
//!
//! | Address | Register |
//! |---|---|
//! | `0x0400_0100` + 4n | TMnCNT_L: reload value (write), counter (read) |
//! | `0x0400_0102` + 4n | TMnCNT_H: bits 0–1 prescaler (F/1, F/64, F/256, F/1024 of the 33.51 MHz bus), bit 2 count-up (cascade, not timer 0), bit 6 IRQ on overflow, bit 7 start |
//!
//! A running timer is not ticked: its counter is computed from the time it
//! last had a known value, and the scheduler fires an event at the overflow.
//! Starting a timer (bit 7 from 0 to 1) loads the reload value.
//!
//! Reference: GBATEK "DS Timers" (and "GBA Timers").

use crate::scheduler::{Event, Scheduler};

/// ARM9 cycles per tick for each prescaler: 2, 128, 512, 2048.
const SHIFT: [u32; 4] = [1, 7, 9, 11];

const START: u16 = 1 << 7;
const IRQ: u16 = 1 << 6;
const COUNT_UP: u16 = 1 << 2;

#[derive(Clone, Copy, Debug, Default)]
struct Timer {
    reload: u16,
    control: u16,
    /// The counter at `since` (or its value while stopped or cascading).
    counter: u16,
    since: u64,
}

impl Timer {
    fn ticking(&self, index: usize) -> bool {
        self.control & START != 0 && (index == 0 || self.control & COUNT_UP == 0)
    }

    fn shift(&self) -> u32 {
        SHIFT[usize::from(self.control & 3)]
    }
}

/// One CPU's timers.
#[derive(Clone, Debug)]
pub struct Timers {
    timers: [Timer; 4],
    arm7: bool,
}

impl Timers {
    /// Four stopped timers. `arm7` selects which CPU's events they use.
    #[must_use]
    pub fn new(arm7: bool) -> Self {
        Self { timers: [Timer::default(); 4], arm7 }
    }

    fn event(&self, index: usize) -> Event {
        if self.arm7 { Event::Timer7(index as u8) } else { Event::Timer9(index as u8) }
    }

    /// The counter of timer `index` at `now`.
    #[must_use]
    pub fn counter(&self, index: usize, now: u64) -> u16 {
        let t = &self.timers[index];
        if t.ticking(index) {
            let ticks = (now.saturating_sub(t.since)) >> t.shift();
            (u64::from(t.counter) + ticks).min(0xFFFF) as u16
        } else {
            t.counter
        }
    }

    /// TMnCNT_H.
    #[must_use]
    pub fn control(&self, index: usize) -> u16 {
        self.timers[index].control
    }

    /// Writes TMnCNT_L.
    pub fn set_reload(&mut self, index: usize, value: u16) {
        self.timers[index].reload = value;
    }

    /// Writes TMnCNT_H.
    pub fn set_control(&mut self, index: usize, value: u16, scheduler: &mut Scheduler) {
        let now = scheduler.now();
        let current = self.counter(index, now);
        let t = &mut self.timers[index];
        let was_running = t.control & START != 0;
        t.control = value & 0xC7;
        t.counter = current;
        t.since = now;
        if !was_running && value & START != 0 {
            t.counter = t.reload;
        }
        self.reschedule(index, scheduler);
    }

    fn reschedule(&mut self, index: usize, scheduler: &mut Scheduler) {
        let t = &self.timers[index];
        let event = self.event(index);
        if t.ticking(index) {
            let delay = (0x1_0000 - u64::from(t.counter)) << t.shift();
            // Keep the sub-tick phase: `since` may be between ticks.
            scheduler.schedule(event, t.since + delay);
        } else {
            scheduler.cancel(event);
        }
    }

    /// Timer `index` overflowed at `time` (its event fired). Reloads it,
    /// cascades into the next timer and returns the IRQ bits to raise.
    pub fn overflow(&mut self, index: usize, time: u64, scheduler: &mut Scheduler) -> u32 {
        let mut irq = 0;
        let mut i = index;
        loop {
            let t = &mut self.timers[i];
            t.counter = t.reload;
            t.since = time;
            if t.control & IRQ != 0 {
                irq |= crate::irq::source::timer(i);
            }
            if t.ticking(i) {
                self.reschedule(i, scheduler);
            }
            // A cascading neighbour counts this overflow.
            let Some(next) = self.timers.get_mut(i + 1) else { break };
            if next.control & (START | COUNT_UP) != START | COUNT_UP {
                break;
            }
            next.counter = next.counter.wrapping_add(1);
            if next.counter != 0 {
                break;
            }
            i += 1;
        }
        irq
    }
}

nds_state::fields!(Timer { reload, control, counter, since });
// Which CPU's timers they are is the console's.
nds_state::fields!(Timers { timers });

#[cfg(test)]
mod tests {
    use super::Timers;
    use crate::scheduler::{Event, Scheduler};

    #[test]
    fn counts_and_overflows_with_cascade() {
        let mut s = Scheduler::new();
        let mut t = Timers::new(false);
        t.set_reload(0, 0xFFF0);
        t.set_control(0, 0xC0, &mut s); // F/1, IRQ, start
        t.set_control(1, 0x84, &mut s); // count-up
        assert_eq!(t.counter(0, 10), 0xFFF5);
        assert_eq!(s.time_of(Event::Timer9(0)), Some(32));
        assert_eq!(s.time_of(Event::Timer9(1)), None);
        let irq = t.overflow(0, 32, &mut s);
        assert_eq!(irq, 1 << 3);
        assert_eq!(t.counter(1, 32), 1);
        assert_eq!(t.counter(0, 34), 0xFFF1);
    }
}
