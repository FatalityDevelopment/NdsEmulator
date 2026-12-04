//! Each CPU's registers by name: the 16 registers of the current mode,
//! CPSR and SPSR, and on the ARM9 the CP15 registers that place memory.
//!
//! `pc` is the address of the next instruction (what runs when the
//! console resumes), not R15 as an instruction reads it (+8 or +4).
//!
//! Reference: GBATEK "ARM CPU Register Set", "ARM CPU Flags & Condition
//! Field (cond)", "ARM CP15 System Control Coprocessor".

use nds_system::Nds;

use crate::Cpu;

/// What a register is, for display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegisterKind {
    /// A general register.
    General,
    /// The program counter.
    ProgramCounter,
    /// The stack pointer.
    StackPointer,
    /// A status register.
    Flags,
    /// A control register.
    Control,
}

/// A named bit range of a register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    /// Its name.
    pub name: &'static str,
    /// Its lowest bit.
    pub lsb: u32,
    /// Its width in bits.
    pub width: u32,
    /// What it means.
    pub description: &'static str,
    /// Named values.
    pub values: &'static [(u64, &'static str)],
}

/// A register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Register {
    /// Its id (`"r0"`, `"sp"`, `"cpsr"`).
    pub id: &'static str,
    /// Other names (`"r13"` for `sp`).
    pub aliases: &'static [&'static str],
    /// What it is.
    pub kind: RegisterKind,
    /// Whether a debugger may write it.
    pub writable: bool,
    /// Its bit fields.
    pub fields: &'static [Field],
}

/// A group of registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group {
    /// Its id.
    pub id: &'static str,
    /// A display name.
    pub name: &'static str,
    /// Its registers.
    pub registers: &'static [Register],
}

const fn general(id: &'static str) -> Register {
    Register { id, aliases: &[], kind: RegisterKind::General, writable: true, fields: &[] }
}

const fn alias(id: &'static str, aliases: &'static [&'static str], kind: RegisterKind) -> Register {
    Register { id, aliases, kind, writable: true, fields: &[] }
}

const GPR: Group = Group {
    id: "gpr",
    name: "Registers",
    registers: &[
        general("r0"),
        general("r1"),
        general("r2"),
        general("r3"),
        general("r4"),
        general("r5"),
        general("r6"),
        general("r7"),
        general("r8"),
        general("r9"),
        general("r10"),
        general("r11"),
        general("r12"),
        alias("sp", &["r13"], RegisterKind::StackPointer),
        alias("lr", &["r14"], RegisterKind::General),
        alias("pc", &["r15"], RegisterKind::ProgramCounter),
    ],
};

const MODES: &[(u64, &str)] = &[
    (0x10, "User"),
    (0x11, "FIQ"),
    (0x12, "IRQ"),
    (0x13, "Supervisor"),
    (0x17, "Abort"),
    (0x1B, "Undefined"),
    (0x1F, "System"),
];

const fn flag(name: &'static str, lsb: u32, description: &'static str) -> Field {
    Field { name, lsb, width: 1, description, values: &[] }
}

const PSR_FIELDS: &[Field] = &[
    Field { name: "M", lsb: 0, width: 5, description: "Mode", values: MODES },
    flag("T", 5, "Thumb state"),
    flag("F", 6, "FIQ disabled"),
    flag("I", 7, "IRQ disabled"),
    flag("Q", 27, "Sticky overflow (ARMv5TE)"),
    flag("V", 28, "Overflow"),
    flag("C", 29, "Carry"),
    flag("Z", 30, "Zero"),
    flag("N", 31, "Negative"),
];

const STATUS: Group = Group {
    id: "status",
    name: "Status",
    registers: &[
        Register {
            id: "cpsr",
            aliases: &[],
            kind: RegisterKind::Flags,
            writable: true,
            fields: PSR_FIELDS,
        },
        Register {
            id: "spsr",
            aliases: &[],
            kind: RegisterKind::Flags,
            writable: true,
            fields: PSR_FIELDS,
        },
    ],
};

const fn cp15(id: &'static str, fields: &'static [Field]) -> Register {
    Register { id, aliases: &[], kind: RegisterKind::Control, writable: false, fields }
}

const TCM_FIELDS: &[Field] = &[
    Field { name: "size", lsb: 1, width: 5, description: "512 << size bytes", values: &[] },
    Field { name: "base", lsb: 12, width: 20, description: "Base address / 4 KiB", values: &[] },
];

const CP15: Group = Group {
    id: "cp15",
    name: "CP15",
    registers: &[
        cp15(
            "control",
            &[
                flag("MPU", 0, "Protection unit enabled"),
                flag("DC", 2, "Data cache enabled"),
                flag("IC", 12, "Instruction cache enabled"),
                flag("V", 13, "High exception vectors (0xFFFF0000)"),
                flag("DTCM", 16, "DTCM enabled"),
                flag("DTCM-L", 17, "DTCM load mode"),
                flag("ITCM", 18, "ITCM enabled"),
                flag("ITCM-L", 19, "ITCM load mode"),
            ],
        ),
        cp15("dtcm", TCM_FIELDS),
        cp15("itcm", TCM_FIELDS),
    ],
};

/// The register groups of `cpu`.
#[must_use]
pub fn groups(cpu: Cpu) -> &'static [Group] {
    match cpu {
        Cpu::Arm9 => &[GPR, STATUS, CP15],
        Cpu::Arm7 => &[GPR, STATUS],
    }
}

/// The register `name` (an id or alias) of `cpu`.
#[must_use]
pub fn find(cpu: Cpu, name: &str) -> Option<&'static Register> {
    groups(cpu)
        .iter()
        .flat_map(|group| group.registers)
        .find(|r| r.id == name || r.aliases.contains(&name))
}

/// Reads register `id` (see [`find`]) of `cpu`; `None` for unknown ids.
/// User and System mode have no SPSR: it reads as the CPSR there, as the
/// CPU's own MRS does.
#[must_use]
pub fn read(nds: &Nds, cpu: Cpu, id: &str) -> Option<u32> {
    let arm = cpu.arm(nds);
    let register = find(cpu, id)?;
    Some(match register.id {
        "pc" => arm.pc(),
        "cpsr" => arm.cpsr().0,
        "spsr" => arm.spsr().unwrap_or(arm.cpsr()).0,
        "control" => arm.cp15().read(1, 0, 0),
        "dtcm" => arm.cp15().read(9, 1, 0),
        "itcm" => arm.cp15().read(9, 1, 1),
        "sp" => arm.reg(13),
        "lr" => arm.reg(14),
        r => arm.reg(r[1..].parse().ok()?),
    })
}

/// Writes register `id` of `cpu`. Writing `pc` jumps there (in the
/// current state); writing CPSR can change the mode and its banked
/// registers. Returns false for unknown or read-only registers.
pub fn write(nds: &mut Nds, cpu: Cpu, id: &str, value: u32) -> bool {
    let Some(register) = find(cpu, id).filter(|r| r.writable) else { return false };
    let arm = cpu.arm_mut(nds);
    match register.id {
        "pc" => arm.set_reg(15, value),
        "cpsr" => arm.set_cpsr(value),
        "spsr" => arm.set_spsr(value),
        "sp" => arm.set_reg(13, value),
        "lr" => arm.set_reg(14, value),
        r => match r[1..].parse() {
            Ok(index) => arm.set_reg(index, value),
            Err(_) => return false,
        },
    }
    true
}

/// The instruction set `cpu` is in: `"thumb"`, or `"arm-v5te"` (ARM9) /
/// `"arm-v4t"` (ARM7).
#[must_use]
pub fn isa(nds: &Nds, cpu: Cpu) -> &'static str {
    if cpu.arm(nds).cpsr().thumb() { "thumb" } else { arm_isa(cpu) }
}

/// `cpu`'s ARM instruction set id.
#[must_use]
pub fn arm_isa(cpu: Cpu) -> &'static str {
    match cpu {
        Cpu::Arm9 => "arm-v5te",
        Cpu::Arm7 => "arm-v4t",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_read_and_write_by_name_and_alias() {
        let mut nds = Nds::new();
        assert!(write(&mut nds, Cpu::Arm7, "r13", 0x0380_FD80));
        assert_eq!(read(&nds, Cpu::Arm7, "sp"), Some(0x0380_FD80));
        assert!(write(&mut nds, Cpu::Arm9, "r5", 5));
        assert_eq!(nds.arm9.reg(5), 5);
        assert!(write(&mut nds, Cpu::Arm9, "pc", 0x0200_0001));
        assert_eq!(read(&nds, Cpu::Arm9, "r15"), Some(0x0200_0000));
        // System mode has no SPSR: it reads as the CPSR and ignores writes.
        // CP15 is read-only and ARM9-only.
        assert!(write(&mut nds, Cpu::Arm9, "cpsr", 0x1F));
        assert!(write(&mut nds, Cpu::Arm9, "spsr", 0x13));
        assert_eq!(read(&nds, Cpu::Arm9, "spsr"), Some(0x1F));
        assert!(!write(&mut nds, Cpu::Arm9, "control", 0));
        assert!(read(&nds, Cpu::Arm9, "control").is_some());
        assert_eq!(read(&nds, Cpu::Arm7, "control"), None);
        assert_eq!(read(&nds, Cpu::Arm9, "r16"), None);
    }

    #[test]
    fn every_register_reads_in_every_mode() {
        // Supervisor has an SPSR; System has none (a debugger still gets one).
        for mode in [0x13, 0x1F] {
            let mut nds = Nds::new();
            nds.arm9.set_cpsr(mode);
            nds.arm7.set_cpsr(mode);
            for cpu in Cpu::ALL {
                for register in groups(cpu).iter().flat_map(|g| g.registers) {
                    assert!(read(&nds, cpu, register.id).is_some(), "{mode:#x} {}", register.id);
                }
            }
        }
    }
}
