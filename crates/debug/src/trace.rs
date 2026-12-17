//! Traces: every instruction run (in chosen ranges), or every access to
//! chosen ranges, recorded without pausing; and coverage, the addresses
//! run with their counts. One trace at a time: starting one ends the last.
//! While one runs, the console runs through the debugger's probe (accesses
//! through the slower watching bus for an access trace).
//!
//! Ranges are bus addresses, with main RAM's mirrors folded together as
//! watchpoints fold them: a range at `0x0200_1000` sees an access at
//! `0x0240_1000` too. Accesses by DMA and the HLE BIOS are not seen.

use std::collections::HashMap;

use nds_system::Access;

use crate::Cpu;

/// What a trace records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceKind {
    /// Instructions run.
    Execution,
    /// Data accesses to the ranges.
    Access,
}

/// One record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TraceRecord {
    /// Its number, from 0.
    pub index: u64,
    /// The frame it was made in.
    pub frame: u64,
    /// The CPU that ran the instruction.
    pub cpu: Cpu,
    /// The instruction's address.
    pub pc: u32,
    /// For access traces: the access.
    pub access: Option<Access>,
}

/// A trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trace {
    /// Its id.
    pub id: u64,
    /// What it records.
    pub kind: TraceKind,
    /// The CPUs traced, by [`Cpu::index`].
    pub cpus: [bool; 2],
    /// Ranges (start, end) on the CPUs' buses: the code traced (all when
    /// empty), or the memory watched.
    pub ranges: Vec<(u32, u32)>,
    /// What it recorded, at most `limit`.
    pub records: Vec<TraceRecord>,
    /// The most records kept.
    pub limit: usize,
    /// Execution traces: each address run, by CPU, with how many times.
    pub coverage: HashMap<(Cpu, u32), u64>,
    /// Still recording.
    pub running: bool,
}

/// Records kept by default.
pub const DEFAULT_LIMIT: usize = 100_000;
/// The most records one trace keeps.
pub const MAX_LIMIT: usize = 5_000_000;

/// An address with main RAM's mirrors folded onto `0x0200_0000`–`0x023F_FFFF`.
fn canonical(address: u32) -> u64 {
    u64::from(if address >> 24 == 0x02 { 0x0200_0000 | (address & 0x3F_FFFF) } else { address })
}

impl Trace {
    pub(crate) fn new(
        id: u64,
        kind: TraceKind,
        cpus: &[Cpu],
        ranges: Vec<(u32, u32)>,
        limit: usize,
    ) -> Self {
        let limit = if limit == 0 { DEFAULT_LIMIT } else { limit.min(MAX_LIMIT) };
        let mut traced = [cpus.is_empty(); 2];
        for cpu in cpus {
            traced[cpu.index()] = true;
        }
        Self {
            id,
            kind,
            cpus: traced,
            ranges,
            records: Vec::new(),
            limit,
            coverage: HashMap::new(),
            running: true,
        }
    }

    /// Whether this trace records `kind` now.
    pub(crate) fn recording(&self, kind: TraceKind) -> bool {
        self.running && self.kind == kind
    }

    /// Whether `size` bytes at `address` overlap a range.
    fn in_ranges(&self, address: u32, size: u32) -> bool {
        let at = canonical(address);
        self.ranges.iter().any(|&(lo, hi)| {
            let start = canonical(lo);
            let end = start + u64::from(hi.wrapping_sub(lo));
            at < end && start < at + u64::from(size.max(1))
        })
    }

    /// Notes an instruction about to run (execution traces).
    pub(crate) fn instruction(&mut self, cpu: Cpu, pc: u32, frame: u64) {
        if !self.recording(TraceKind::Execution) || !self.cpus[cpu.index()] {
            return;
        }
        if !self.ranges.is_empty() && !self.in_ranges(pc, 1) {
            return;
        }
        *self.coverage.entry((cpu, pc)).or_insert(0) += 1;
        self.push(cpu, pc, frame, None);
    }

    /// Notes an access by the instruction at `pc` (access traces).
    pub(crate) fn access(&mut self, cpu: Cpu, pc: u32, access: Access, frame: u64) {
        if self.recording(TraceKind::Access)
            && self.cpus[cpu.index()]
            && self.in_ranges(access.address, u32::from(access.size))
        {
            self.push(cpu, pc, frame, Some(access));
        }
    }

    fn push(&mut self, cpu: Cpu, pc: u32, frame: u64, access: Option<Access>) {
        if self.records.len() < self.limit {
            let index = self.records.len() as u64;
            self.records.push(TraceRecord { index, frame, cpu, pc, access });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(address: u32) -> Access {
        Access { address, size: 4, write: false, value: 0 }
    }

    #[test]
    fn access_traces_see_their_ranges_and_main_ram_mirrors() {
        let mut t = Trace::new(1, TraceKind::Access, &[], vec![(0x0200_1000, 0x0200_1004)], 0);
        t.access(Cpu::Arm9, 0x0200_0100, read(0x0200_1000), 3);
        t.access(Cpu::Arm7, 0x0380_0000, read(0x0240_1000), 3);
        t.access(Cpu::Arm9, 0x0200_0100, read(0x0200_1004), 3);
        assert_eq!(t.records.len(), 2);
        assert_eq!((t.records[1].cpu, t.records[1].index, t.records[1].frame), (Cpu::Arm7, 1, 3));
        // Execution is not recorded by an access trace.
        t.instruction(Cpu::Arm9, 0x0200_1000, 3);
        assert_eq!(t.records.len(), 2);
    }

    #[test]
    fn traces_keep_to_their_cpus_ranges_and_limit() {
        let mut t = Trace::new(1, TraceKind::Execution, &[Cpu::Arm9], vec![(0x100, 0x200)], 2);
        t.instruction(Cpu::Arm7, 0x100, 0);
        t.instruction(Cpu::Arm9, 0x300, 0);
        for _ in 0..3 {
            t.instruction(Cpu::Arm9, 0x104, 0);
        }
        assert_eq!(t.records.len(), 2);
        assert_eq!(t.coverage[&(Cpu::Arm9, 0x104)], 3);
        t.running = false;
        t.instruction(Cpu::Arm9, 0x104, 0);
        assert_eq!(t.coverage[&(Cpu::Arm9, 0x104)], 3);
    }
}
