//! Inter-processor communication: the sync register and the two 16-word
//! FIFOs between the CPUs.
//!
//! | Address | Register |
//! |---|---|
//! | `0x0400_0180` | IPCSYNC: bits 0–3 input (the other CPU's output), 8–11 output, 13 send an IRQ to the other CPU (write), 14 IRQ enable |
//! | `0x0400_0184` | IPCFIFOCNT: 0 send empty, 1 send full, 2 send-empty IRQ, 3 clear send FIFO (write), 8 receive empty, 9 receive full, 10 receive-not-empty IRQ, 14 error (write 1 to acknowledge), 15 enable |
//! | `0x0400_0188` | IPCFIFOSEND (write) |
//! | `0x0410_0000` | IPCFIFORECV (read) |
//!
//! Sending to a full FIFO or receiving from an empty one sets the error bit.
//! With the FIFOs disabled, sends are dropped and a receive returns the
//! oldest word without removing it. Both IRQs are edge-triggered on the
//! condition becoming true, including by setting the enable bit.
//!
//! Reference: GBATEK "DS Inter Process Communication (IPC)".

use crate::irq::source;

/// A 16-word FIFO.
#[derive(Clone, Copy, Debug, Default)]
struct Fifo {
    words: [u32; 16],
    head: usize,
    len: usize,
    /// The last word that left (what an empty receive returns).
    last: u32,
}

impl Fifo {
    fn push(&mut self, value: u32) -> bool {
        if self.len == 16 {
            return false;
        }
        self.words[(self.head + self.len) % 16] = value;
        self.len += 1;
        true
    }

    fn front(&self) -> u32 {
        if self.len == 0 { self.last } else { self.words[self.head] }
    }

    fn pop(&mut self) -> Option<u32> {
        if self.len == 0 {
            return None;
        }
        self.last = self.words[self.head];
        self.head = (self.head + 1) % 16;
        self.len -= 1;
        Some(self.last)
    }

    fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
        self.last = 0;
    }
}

/// One CPU's side.
#[derive(Clone, Copy, Debug, Default)]
struct Side {
    /// IPCSYNC bits 8–11 and 14.
    sync: u16,
    /// IPCFIFOCNT bits 2, 10, 14, 15.
    control: u16,
    /// Words this CPU sent and the other has not received.
    send: Fifo,
}

/// Both CPUs' IPC registers. Index 0 is the ARM9, 1 the ARM7. Methods
/// return the IRQ bits to raise as `[arm9, arm7]`.
#[derive(Clone, Debug, Default)]
pub struct Ipc {
    sides: [Side; 2],
}

impl Ipc {
    /// IPCSYNC as CPU `cpu` reads it.
    #[must_use]
    pub fn sync(&self, cpu: usize) -> u16 {
        let input = (self.sides[cpu ^ 1].sync >> 8) & 0xF;
        self.sides[cpu].sync | input
    }

    /// Writes IPCSYNC.
    pub fn set_sync(&mut self, cpu: usize, value: u16) -> [u32; 2] {
        self.sides[cpu].sync = value & 0x4F00;
        let mut irq = [0; 2];
        if value & (1 << 13) != 0 && self.sides[cpu ^ 1].sync & (1 << 14) != 0 {
            irq[cpu ^ 1] = source::IPC_SYNC;
        }
        irq
    }

    /// IPCFIFOCNT as CPU `cpu` reads it.
    #[must_use]
    pub fn control(&self, cpu: usize) -> u16 {
        let (send, recv) = (&self.sides[cpu].send, &self.sides[cpu ^ 1].send);
        let mut value = self.sides[cpu].control;
        value |= u16::from(send.len == 0) | u16::from(send.len == 16) << 1;
        value |= u16::from(recv.len == 0) << 8 | u16::from(recv.len == 16) << 9;
        value
    }

    /// Writes IPCFIFOCNT.
    pub fn set_control(&mut self, cpu: usize, value: u16) -> [u32; 2] {
        let mut irq = [0; 2];
        let side = &mut self.sides[cpu];
        let old = side.control;
        if value & (1 << 3) != 0 {
            side.send.clear();
        }
        let error = if value & (1 << 14) != 0 { 0 } else { old & (1 << 14) };
        side.control = (value & 0x8404) | error;
        // Enabling an IRQ whose condition already holds fires it.
        if old & 4 == 0 && value & 4 != 0 && side.send.len == 0 {
            irq[cpu] |= source::IPC_SEND_EMPTY;
        }
        if old & (1 << 10) == 0 && value & (1 << 10) != 0 && self.sides[cpu ^ 1].send.len != 0 {
            irq[cpu] |= source::IPC_RECV_NOT_EMPTY;
        }
        irq
    }

    /// Writes IPCFIFOSEND.
    pub fn send(&mut self, cpu: usize, value: u32) -> [u32; 2] {
        let mut irq = [0; 2];
        if self.sides[cpu].control & (1 << 15) == 0 {
            return irq;
        }
        let was_empty = self.sides[cpu].send.len == 0;
        if !self.sides[cpu].send.push(value) {
            self.sides[cpu].control |= 1 << 14;
        } else if was_empty && self.sides[cpu ^ 1].control & (1 << 10) != 0 {
            irq[cpu ^ 1] = source::IPC_RECV_NOT_EMPTY;
        }
        irq
    }

    /// Reads IPCFIFORECV. Returns the word and the IRQ bits.
    pub fn receive(&mut self, cpu: usize) -> (u32, [u32; 2]) {
        let mut irq = [0; 2];
        let other = cpu ^ 1;
        if self.sides[cpu].control & (1 << 15) == 0 {
            return (self.sides[other].send.front(), irq);
        }
        match self.sides[other].send.pop() {
            Some(value) => {
                if self.sides[other].send.len == 0 && self.sides[other].control & 4 != 0 {
                    irq[other] = source::IPC_SEND_EMPTY;
                }
                (value, irq)
            }
            None => {
                self.sides[cpu].control |= 1 << 14;
                (self.sides[other].send.last, irq)
            }
        }
    }
}

nds_state::fields!(Fifo { words, head, len, last });
nds_state::fields!(Side { sync, control, send });
nds_state::fields!(Ipc { sides });

#[cfg(test)]
mod tests {
    use super::Ipc;
    use crate::irq::source;

    #[test]
    fn sync_and_fifo_between_cpus() {
        let mut ipc = Ipc::default();
        assert_eq!(ipc.set_sync(1, 0x4000), [0, 0]);
        assert_eq!(ipc.set_sync(0, 0x2700), [0, source::IPC_SYNC]);
        assert_eq!(ipc.sync(1) & 0xF, 7);

        ipc.set_control(0, 0x8000);
        assert_eq!(ipc.set_control(1, 0x8404), [0, source::IPC_SEND_EMPTY]);
        assert_eq!(ipc.send(0, 42), [0, source::IPC_RECV_NOT_EMPTY]);
        assert_eq!(ipc.control(0) & 3, 0);
        assert_eq!(ipc.control(1) & 0x300, 0);
        assert_eq!(ipc.receive(1), (42, [0, 0]));
        assert_eq!(ipc.receive(1).0, 42, "empty: the last word again");
        assert_ne!(ipc.control(1) & 0x4000, 0, "and the error bit");
        ipc.set_control(1, 0xC000);
        assert_eq!(ipc.control(1) & 0x4000, 0);
        for i in 0..17 {
            ipc.send(0, i);
        }
        assert_eq!(ipc.control(0) & 0x4002, 0x4002);
    }
}
