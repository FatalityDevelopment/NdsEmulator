//! Breakpoints, Memory, Registers and Code.

use nds_debug::{
    Action, Breakpoint, Cpu, Kind,
    disasm::{self, Flow, Instruction},
    hints::{self, HintLevel, Seed},
    registers,
    space::{self, Kind as SpaceKind},
};
use tonic::{Request, Response, Status};

use super::{Cdp, Reply, Streamed, cpu, debug_error};
use crate::{
    MAX_MESSAGE_BYTES,
    proto::{
        self as cdp, breakpoints_server::Breakpoints, code_server::Code, memory_server::Memory,
        registers_server::Registers,
    },
};

/// The most instructions one `Disassemble` returns.
const MAX_INSTRUCTIONS: u32 = 4096;

// ── Breakpoints ─────────────────────────────────────────────────────────

/// Where plain memories appear on a CPU's bus, so an address given in one
/// (a breakpoint in main RAM) names a bus address. Without a CPU (a
/// watchpoint on either), only the buses and main RAM, which both CPUs
/// see at the same addresses, can be named.
pub(super) fn bus_address(cpu: Option<Cpu>, address: &cdp::Address) -> Result<u32, Status> {
    let offset = u32::try_from(address.address)
        .map_err(|_| Status::invalid_argument("DS addresses are 32-bit"))?;
    let space = address.space.as_str();
    let base: u32 = match (space, cpu) {
        ("" | "arm9" | "arm7", None) => 0,
        ("", Some(_)) => 0,
        (id, Some(cpu)) if id == cpu.id() => 0,
        ("main-ram", _) => 0x0200_0000,
        ("itcm", Some(Cpu::Arm9)) => 0,
        ("bios9", Some(Cpu::Arm9)) => 0xFFFF_0000,
        ("arm7-wram", Some(Cpu::Arm7)) => 0x0380_0000,
        ("bios7", Some(Cpu::Arm7)) => 0,
        (id, Some(cpu)) => {
            return Err(Status::invalid_argument(format!(
                "space {id:?} is not on the {}'s bus",
                cpu.id()
            )));
        }
        (id, None) => {
            return Err(Status::invalid_argument(format!(
                "space {id:?} is not at one address for both CPUs: name a CPU"
            )));
        }
    };
    Ok(base.wrapping_add(offset))
}

fn breakpoint_to_wire(b: &Breakpoint) -> cdp::Breakpoint {
    let cpu = b.cpu.map(Cpu::id).unwrap_or_default();
    // Either CPU's watchpoints are on main RAM or an address both buses
    // share; they show as the ARM9's.
    let space = b.cpu.unwrap_or(Cpu::Arm9).id();
    cdp::Breakpoint {
        id: b.id,
        kind: match b.kind {
            Kind::Execute => cdp::BreakpointKind::Execute,
            Kind::Read => cdp::BreakpointKind::Read,
            Kind::Write => cdp::BreakpointKind::Write,
            Kind::Access => cdp::BreakpointKind::Access,
        }
        .into(),
        cpu: cpu.into(),
        address: Some(cdp::Address { space: space.into(), address: u64::from(b.address) }),
        length: u64::from(b.length),
        condition: b.condition.clone(),
        action: match b.action {
            Action::Pause => cdp::BreakpointAction::Pause,
            Action::Log => cdp::BreakpointAction::Log,
        }
        .into(),
        log_format: b.log_format.clone(),
        enabled: b.enabled,
        temporary: b.temporary,
        hits: b.hits,
        hit_target: b.hit_target,
        label: b.label.clone(),
    }
}

fn breakpoint_from_wire(b: cdp::Breakpoint) -> Result<Breakpoint, Status> {
    let kind = match cdp::BreakpointKind::try_from(b.kind) {
        Ok(cdp::BreakpointKind::Execute | cdp::BreakpointKind::Unspecified) => Kind::Execute,
        Ok(cdp::BreakpointKind::Read) => Kind::Read,
        Ok(cdp::BreakpointKind::Write) => Kind::Write,
        Ok(cdp::BreakpointKind::Access) => Kind::Access,
        Err(_) => return Err(Status::invalid_argument("unknown breakpoint kind")),
    };
    let address = b.address.unwrap_or_default();
    let cpu = if !b.cpu.is_empty() {
        Some(cpu(&b.cpu)?)
    } else if kind == Kind::Execute {
        // Without a CPU, a bus space says which.
        Some(Cpu::from_id(&address.space).unwrap_or(Cpu::Arm9))
    } else {
        None
    };
    let length = match kind {
        Kind::Execute => 0,
        _ => u32::try_from(b.length)
            .ok()
            .filter(|&l| l > 0)
            .ok_or_else(|| Status::invalid_argument("a watchpoint needs a length (up to 4 GiB)"))?,
    };
    Ok(Breakpoint {
        id: 0,
        kind,
        cpu,
        address: bus_address(cpu, &address)?,
        length,
        enabled: b.enabled,
        temporary: b.temporary,
        hits: 0,
        hit_target: b.hit_target,
        condition: b.condition,
        action: match cdp::BreakpointAction::try_from(b.action) {
            Ok(cdp::BreakpointAction::Log) => Action::Log,
            _ => Action::Pause,
        },
        log_format: b.log_format,
        label: b.label,
    })
}

#[tonic::async_trait]
impl Breakpoints for Cdp {
    async fn set(
        &self,
        request: Request<cdp::SetBreakpointRequest>,
    ) -> Reply<cdp::SetBreakpointReply> {
        let wire = request
            .into_inner()
            .breakpoint
            .ok_or_else(|| Status::invalid_argument("no breakpoint given"))?;
        let breakpoint = breakpoint_from_wire(wire)?;
        let set = self
            .host
            .call(move |m| m.debugger.set_breakpoint(breakpoint))
            .await?
            .map_err(debug_error)?;
        Ok(Response::new(cdp::SetBreakpointReply { breakpoint: Some(breakpoint_to_wire(&set)) }))
    }

    async fn remove(
        &self,
        request: Request<cdp::RemoveBreakpointRequest>,
    ) -> Reply<cdp::RemoveBreakpointReply> {
        let id = request.into_inner().id;
        self.host.call(move |m| m.debugger.remove_breakpoint(id)).await?.map_err(debug_error)?;
        Ok(Response::new(cdp::RemoveBreakpointReply {}))
    }

    async fn set_enabled(
        &self,
        request: Request<cdp::SetBreakpointEnabledRequest>,
    ) -> Reply<cdp::SetBreakpointEnabledReply> {
        let cdp::SetBreakpointEnabledRequest { id, enabled } = request.into_inner();
        self.host
            .call(move |m| m.debugger.set_breakpoint_enabled(id, enabled))
            .await?
            .map_err(debug_error)?;
        Ok(Response::new(cdp::SetBreakpointEnabledReply {}))
    }

    async fn list(
        &self,
        _: Request<cdp::ListBreakpointsRequest>,
    ) -> Reply<cdp::ListBreakpointsReply> {
        let breakpoints =
            self.host.call(|m| m.debugger.breakpoints().map(breakpoint_to_wire).collect()).await?;
        Ok(Response::new(cdp::ListBreakpointsReply { breakpoints }))
    }
}

// ── Memory ──────────────────────────────────────────────────────────────

fn find_space(id: &str) -> Result<&'static space::Space, Status> {
    space::find(id).ok_or_else(|| Status::not_found(format!("no memory space {id:?}")))
}

/// A checked read request: its space, address and length.
fn read_request(
    range: Option<cdp::AddressRange>,
) -> Result<(&'static space::Space, u64, usize), Status> {
    let range = range.ok_or_else(|| Status::invalid_argument("no range given"))?;
    let space = find_space(&range.space)?;
    let length = usize::try_from(range.length)
        .ok()
        .filter(|&l| l <= MAX_MESSAGE_BYTES - 1024)
        .ok_or_else(|| Status::invalid_argument("the range is longer than a message can hold"))?;
    Ok((space, range.address, length))
}

fn read_reply((data, unreadable): (Vec<u8>, Vec<std::ops::Range<u64>>)) -> cdp::ReadMemoryReply {
    cdp::ReadMemoryReply {
        data,
        unreadable: unreadable
            .into_iter()
            .map(|r| cdp::ByteSpan { offset: r.start, length: r.end - r.start })
            .collect(),
    }
}

#[tonic::async_trait]
impl Memory for Cdp {
    async fn read(&self, request: Request<cdp::ReadMemoryRequest>) -> Reply<cdp::ReadMemoryReply> {
        let request = request.into_inner();
        let (space, address, length) = read_request(request.range)?;
        let peek = request.peek;
        let read =
            self.host.call(move |m| space::read(&mut m.nds, space, address, length, peek)).await?;
        Ok(Response::new(read_reply(read)))
    }

    async fn read_many(&self, request: Request<cdp::ReadManyRequest>) -> Reply<cdp::ReadManyReply> {
        let request = request.into_inner();
        let ranges = request
            .ranges
            .into_iter()
            .map(|r| read_request(Some(r)))
            .collect::<Result<Vec<_>, _>>()?;
        let total: usize = ranges.iter().map(|&(_, _, length)| length).sum();
        if total > MAX_MESSAGE_BYTES - 1024 {
            return Err(Status::invalid_argument("the ranges are longer than a message can hold"));
        }
        let peek = request.peek;
        let results = self
            .host
            .call(move |m| {
                ranges
                    .into_iter()
                    .map(|(space, address, length)| {
                        read_reply(space::read(&mut m.nds, space, address, length, peek))
                    })
                    .collect()
            })
            .await?;
        Ok(Response::new(cdp::ReadManyReply { results }))
    }

    async fn write(
        &self,
        request: Request<cdp::WriteMemoryRequest>,
    ) -> Reply<cdp::WriteMemoryReply> {
        let request = request.into_inner();
        let address =
            request.address.ok_or_else(|| Status::invalid_argument("no address given"))?;
        let space = find_space(&address.space)?;
        let at = address.address;
        let data = request.data;
        let written = self.host.call(move |m| space::write(&mut m.nds, space, at, &data)).await?;
        Ok(Response::new(cdp::WriteMemoryReply { written: written as u64 }))
    }

    type WatchStream = Streamed<cdp::MemoryChange>;

    async fn watch(&self, _: Request<cdp::WatchMemoryRequest>) -> Reply<Self::WatchStream> {
        Err(Status::unimplemented("memory watches are not available yet"))
    }

    async fn translate(
        &self,
        request: Request<cdp::TranslateRequest>,
    ) -> Reply<cdp::TranslateReply> {
        // The DS has no MMU: a CPU address is its bus address.
        let request = request.into_inner();
        let cpu = cpu(&request.cpu)?;
        Ok(Response::new(cdp::TranslateReply {
            mapped: true,
            physical: Some(cdp::Address {
                space: cpu.id().into(),
                address: request.address & 0xFFFF_FFFF,
            }),
        }))
    }
}

// ── Registers ───────────────────────────────────────────────────────────

fn value(v: u32) -> cdp::Value {
    cdp::Value { bytes: v.to_le_bytes().to_vec(), u64: Some(u64::from(v)) }
}

#[tonic::async_trait]
impl Registers for Cdp {
    async fn read(
        &self,
        request: Request<cdp::ReadRegistersRequest>,
    ) -> Reply<cdp::ReadRegistersReply> {
        let request = request.into_inner();
        let cpu = cpu(&request.cpu)?;
        for group in &request.groups {
            if !registers::groups(cpu).iter().any(|g| g.id == group) {
                return Err(Status::not_found(format!(
                    "the {} has no register group {group:?}",
                    cpu.id()
                )));
            }
        }
        let groups = request.groups;
        let reply = self
            .host
            .call(move |m| {
                let values = registers::groups(cpu)
                    .iter()
                    .filter(|g| groups.is_empty() || groups.iter().any(|id| id == g.id))
                    .flat_map(|g| g.registers)
                    .filter_map(|r| {
                        Some((r.id.to_string(), value(registers::read(&m.nds, cpu, r.id)?)))
                    })
                    .collect();
                cdp::ReadRegistersReply { values, isa: registers::isa(&m.nds, cpu).into() }
            })
            .await?;
        Ok(Response::new(reply))
    }

    async fn write(
        &self,
        request: Request<cdp::WriteRegisterRequest>,
    ) -> Reply<cdp::WriteRegisterReply> {
        let request = request.into_inner();
        let cpu = cpu(&request.cpu)?;
        let register = registers::find(cpu, &request.register).ok_or_else(|| {
            Status::not_found(format!("the {} has no register {:?}", cpu.id(), request.register))
        })?;
        if !register.writable {
            return Err(Status::failed_precondition(format!("{} is read-only", register.id)));
        }
        let v = request.value.unwrap_or_default();
        let v = match v.u64 {
            Some(v) => v as u32,
            None => {
                let mut bytes = [0u8; 4];
                for (to, from) in bytes.iter_mut().zip(&v.bytes) {
                    *to = *from;
                }
                u32::from_le_bytes(bytes)
            }
        };
        let id = register.id;
        let written = self.host.call(move |m| registers::write(&mut m.nds, cpu, id, v)).await?;
        if !written {
            return Err(Status::failed_precondition(format!("{id} cannot be written now")));
        }
        Ok(Response::new(cdp::WriteRegisterReply {}))
    }
}

// ── Code ────────────────────────────────────────────────────────────────

fn instruction_to_wire(i: &Instruction, hint: String) -> cdp::Instruction {
    cdp::Instruction {
        address: u64::from(i.address),
        bytes: i.bytes.clone(),
        mnemonic: i.mnemonic.clone(),
        operands: i.operands.clone(),
        text: i.text(),
        target: i.target.map(u64::from),
        flow: match i.flow {
            Flow::Normal => cdp::InstructionFlow::Normal,
            Flow::Branch => cdp::InstructionFlow::Branch,
            Flow::Call => cdp::InstructionFlow::Call,
            Flow::Return => cdp::InstructionFlow::Return,
            Flow::Jump => cdp::InstructionFlow::Jump,
            Flow::Syscall => cdp::InstructionFlow::Syscall,
            Flow::Invalid => cdp::InstructionFlow::Invalid,
        }
        .into(),
        in_delay_slot: false,
        hint,
    }
}

/// Decodes `data` as if at `address`.
fn disassemble_bytes(cpu: Cpu, address: u32, thumb: bool, data: &[u8]) -> Vec<Instruction> {
    let model = cpu.model();
    let mut out = Vec::new();
    let mut at = 0;
    if thumb {
        let half = |i: usize| data.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
        while let Some(op) = half(at) {
            let instruction =
                disasm::thumb(model, address + at as u32, op, half(at + 2).unwrap_or(0));
            if at + instruction.bytes.len() > data.len() {
                break;
            }
            at += instruction.bytes.len();
            out.push(instruction);
        }
    } else {
        while let Some(b) = data.get(at..at + 4) {
            out.push(disasm::arm(
                model,
                address + at as u32,
                u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            ));
            at += 4;
        }
    }
    out
}

/// The most bytes one code search covers.
const MAX_CODE_SEARCH: u64 = 64 << 20;

/// What a code search looks for in each instruction's line.
#[derive(Debug, Clone)]
enum CodePattern {
    /// Text anywhere in the line, ignoring case.
    Text(String),
    Regex(regex::Regex),
    /// Nothing: only branch targets match.
    None,
}

impl CodePattern {
    fn new(pattern: &str, regex: bool) -> Result<Self, String> {
        Ok(match (pattern.is_empty(), regex) {
            (true, _) => Self::None,
            (false, true) => Self::Regex(
                regex::RegexBuilder::new(pattern)
                    .case_insensitive(true)
                    .build()
                    .map_err(|e| e.to_string())?,
            ),
            (false, false) => Self::Text(pattern.to_lowercase()),
        })
    }

    fn matches(&self, line: &str) -> bool {
        match self {
            Self::Text(t) => line.to_lowercase().contains(t.as_str()),
            Self::Regex(r) => r.is_match(line),
            Self::None => false,
        }
    }
}

/// The addresses of instructions in `data` (read from `start`) whose line
/// (`"<address> <mnemonic> <operands>"`) matches `pattern`, or whose branch
/// target is in one of `targets`; at most `limit`, ascending, and whether
/// more matched. DS code mixes ARM and Thumb, so the range is decoded both
/// ways (ARM on words, Thumb on halfwords) and either may match.
fn search_code(
    cpu: Cpu,
    start: u32,
    data: &[u8],
    pattern: &CodePattern,
    targets: &[std::ops::Range<u64>],
    limit: usize,
) -> (Vec<u64>, bool) {
    let mut found = Vec::new();
    for thumb in [false, true] {
        for i in disassemble_bytes(cpu, start, thumb, data) {
            let line = format!("{:08x} {} {}", i.address, i.mnemonic, i.operands);
            let hit = pattern.matches(line.trim_end())
                || i.target.is_some_and(|t| targets.iter().any(|r| r.contains(&u64::from(t))));
            if hit {
                found.push(u64::from(i.address));
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    let truncated = found.len() > limit;
    found.truncate(limit);
    (found, truncated)
}

#[tonic::async_trait]
impl Code for Cdp {
    async fn disassemble(
        &self,
        request: Request<cdp::DisassembleRequest>,
    ) -> Reply<cdp::DisassembleReply> {
        let request = request.into_inner();
        let cpu = cpu(&request.cpu)?;
        let thumb = match request.isa.as_str() {
            "" => None,
            "thumb" => Some(true),
            "arm" | "arm-v5te" | "arm-v4t" => Some(false),
            other => {
                return Err(Status::invalid_argument(format!("unknown instruction set {other:?}")));
            }
        };
        let address = match &request.address {
            Some(address) => {
                let space =
                    if address.space.is_empty() { cpu.id() } else { address.space.as_str() };
                if find_space(space)?.kind != SpaceKind::Bus {
                    bus_address(Some(cpu), address)?
                } else if space == cpu.id() {
                    u32::try_from(address.address)
                        .map_err(|_| Status::invalid_argument("DS addresses are 32-bit"))?
                } else {
                    return Err(Status::invalid_argument(format!(
                        "the {} does not run code from {space:?}",
                        cpu.id()
                    )));
                }
            }
            None => self.host.call(move |m| cpu.arm(&m.nds).pc()).await?,
        };
        let data = request.data;
        let (count, before) =
            (request.count.clamp(1, MAX_INSTRUCTIONS), request.before.min(MAX_INSTRUCTIONS));
        let level = match cdp::HintLevel::try_from(request.hints) {
            Ok(cdp::HintLevel::Full) => HintLevel::Full,
            Ok(cdp::HintLevel::Addresses) => HintLevel::Addresses,
            _ => HintLevel::None,
        };
        let (instructions, hints) = self
            .host
            .call(move |m| {
                let thumb = thumb.unwrap_or_else(|| cpu.arm(&m.nds).cpsr().thumb());
                if !data.is_empty() {
                    let out = disassemble_bytes(cpu, address, thumb, &data);
                    let none = vec![String::new(); out.len()];
                    return (out, none);
                }
                let size = if thumb { 2 } else { 4 };
                let mut at = (address & !(size - 1)).wrapping_sub(before * size);
                let mut out = Vec::new();
                for _ in 0..before + count {
                    let instruction = disasm::at(&mut m.nds, cpu, at, thumb);
                    at = at.wrapping_add(instruction.size());
                    out.push(instruction);
                }
                // A paused CPU's registers seed the rows from its PC on.
                let seed = m.debugger.paused().map(|_| Seed::of(&m.nds, cpu));
                let hints = hints::hints(&mut m.nds, cpu, &out, thumb, seed, level);
                (out, hints)
            })
            .await?;
        Ok(Response::new(cdp::DisassembleReply {
            instructions: instructions
                .iter()
                .zip(hints)
                .map(|(i, hint)| instruction_to_wire(i, hint))
                .collect(),
        }))
    }

    async fn assemble(&self, _: Request<cdp::AssembleRequest>) -> Reply<cdp::AssembleReply> {
        Err(Status::unimplemented("there is no assembler yet"))
    }

    async fn search(
        &self,
        request: Request<cdp::CodeSearchRequest>,
    ) -> Reply<cdp::CodeSearchReply> {
        let r = request.into_inner();
        let cpu = cpu(&r.cpu)?;
        let range = r.range.ok_or_else(|| Status::invalid_argument("no range given"))?;
        if range.length > MAX_CODE_SEARCH {
            return Err(Status::invalid_argument(format!(
                "{:#x} bytes is more than one code search covers",
                range.length
            )));
        }
        let pattern = CodePattern::new(&r.pattern, r.regex).map_err(Status::invalid_argument)?;
        let targets: Vec<std::ops::Range<u64>> =
            r.targets.iter().map(|t| t.address..t.address.saturating_add(t.length)).collect();
        let limit = if r.limit == 0 { 10_000 } else { r.limit as usize };
        let start = if range.space.is_empty() || range.space == cpu.id() {
            u32::try_from(range.address)
                .map_err(|_| Status::invalid_argument("DS addresses are 32-bit"))?
        } else {
            bus_address(Some(cpu), &cdp::Address { space: range.space, address: range.address })?
        };
        let length = range.length as usize;
        let (addresses, truncated) = self
            .host
            .call(move |m| {
                let bus = space::find(cpu.id()).expect("each CPU has a bus space");
                let (data, _) = space::read(&mut m.nds, bus, u64::from(start), length, true);
                search_code(cpu, start, &data, &pattern, &targets, limit)
            })
            .await?;
        Ok(Response::new(cdp::CodeSearchReply { addresses, truncated }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breakpoint_addresses_in_memories_map_to_the_bus() {
        let at = |space: &str, address| cdp::Address { space: space.into(), address };
        let (arm9, arm7) = (Some(Cpu::Arm9), Some(Cpu::Arm7));
        assert_eq!(bus_address(arm9, &at("main-ram", 0x10)).unwrap(), 0x0200_0010);
        assert_eq!(bus_address(arm9, &at("arm9", 0x0200_0010)).unwrap(), 0x0200_0010);
        assert_eq!(bus_address(arm7, &at("arm7-wram", 4)).unwrap(), 0x0380_0004);
        assert!(bus_address(arm7, &at("itcm", 0)).is_err());
        assert!(bus_address(arm9, &at("arm9", 1 << 32)).is_err());
        assert_eq!(bus_address(None, &at("main-ram", 8)).unwrap(), 0x0200_0008);
        assert!(bus_address(None, &at("dtcm", 0)).is_err());
    }

    #[test]
    fn bytes_disassemble_as_given() {
        // mov r0, #1 ; bx lr  /  thumb: movs r0, #1 ; bl (pair) cut short
        let arm = disassemble_bytes(
            Cpu::Arm9,
            0x100,
            false,
            &[1, 0, 0xA0, 0xE3, 0x1E, 0xFF, 0x2F, 0xE1, 0],
        );
        assert_eq!(
            arm.iter().map(Instruction::text).collect::<Vec<_>>(),
            ["mov r0, #0x1", "bx lr"]
        );
        let thumb = disassemble_bytes(Cpu::Arm9, 0x100, true, &[1, 0x20, 0x01, 0xF0]);
        // A BL prefix without its suffix shows as a halfword of its own.
        assert_eq!(thumb.iter().map(Instruction::size).collect::<Vec<_>>(), [2, 2]);
    }

    #[test]
    fn code_search_finds_calls_and_text() {
        // bl 0x02000010; mov r0, r0; bx lr
        let words: [u32; 3] = [0xEB00_0002, 0xE1A0_0000, 0xE12F_FF1E];
        let data: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let call = 0x0200_0010..0x0200_0014;
        let calls = std::slice::from_ref(&call);
        let (found, more) =
            search_code(Cpu::Arm9, 0x0200_0000, &data, &CodePattern::None, calls, 10);
        assert_eq!((found, more), (vec![0x0200_0000], false));
        let bx = CodePattern::new("bx lr", false).unwrap();
        let (found, _) = search_code(Cpu::Arm9, 0x0200_0000, &data, &bx, &[], 10);
        assert!(found.contains(&0x0200_0008), "{found:x?}");
        let any = CodePattern::new("^0200000", true).unwrap();
        let (found, more) = search_code(Cpu::Arm9, 0x0200_0000, &data, &any, &[], 2);
        assert_eq!(found.len(), 2);
        assert!(more);
        assert!(CodePattern::new("(", true).is_err());
    }
}
