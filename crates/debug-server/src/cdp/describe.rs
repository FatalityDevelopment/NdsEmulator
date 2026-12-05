//! `Target.Describe`: what the DS is, in CDP's terms.

use nds_debug::{
    Cpu, registers,
    space::{self, Kind, RegionKind, SPACES},
};
use nds_system::keys;

use super::CAPABILITIES;
use crate::{Machine, proto as cdp};

/// The screens' ids, top first.
pub(crate) const SCREENS: [&str; 2] = ["top", "bottom"];

/// The built-in controls' input port and device.
pub(crate) const PORT: &str = "builtin";
pub(crate) const DEVICE: &str = "nds-builtin";

/// The touch screen's pointer control.
pub(crate) const TOUCH: &str = "touch";

/// The buttons: control id, name, KEYINPUT/EXTKEYIN bit.
pub(crate) const BUTTONS: [(&str, &str, u32); 12] = [
    ("a", "A", keys::A),
    ("b", "B", keys::B),
    ("x", "X", keys::X),
    ("y", "Y", keys::Y),
    ("l", "L", keys::L),
    ("r", "R", keys::R),
    ("start", "Start", keys::START),
    ("select", "Select", keys::SELECT),
    ("up", "Up", keys::UP),
    ("down", "Down", keys::DOWN),
    ("left", "Left", keys::LEFT),
    ("right", "Right", keys::RIGHT),
];

pub(crate) fn system() -> cdp::System {
    cdp::System {
        id: "nds".into(),
        name: "Nintendo DS".into(),
        manufacturer: "Nintendo".into(),
        variant: String::new(),
    }
}

/// The description of `machine` as it is now.
pub(crate) fn describe(machine: &Machine, revision: u64) -> cdp::TargetDescription {
    cdp::TargetDescription {
        system: Some(system()),
        game: game(machine),
        cpus: Cpu::ALL.into_iter().map(cpu).collect(),
        spaces: SPACES.iter().map(|s| memory_space(machine, s)).collect(),
        screens: screens(),
        input_ports: vec![input_port()],
        storage: vec![super::storage::slot(machine)],
        expansions: Vec::new(),
        cheat_formats: nds_debug::cheats::FORMATS.iter().map(|&f| f.into()).collect(),
        capabilities: CAPABILITIES.iter().map(|&c| c.into()).collect(),
        settings_schema_json: r#"{"type":"object","properties":{}}"#.into(),
        extensions: Vec::new(),
        revision,
    }
}

pub(crate) fn game(machine: &Machine) -> Option<cdp::Game> {
    let game = machine.game.as_ref()?;
    let header = game.rom.header();
    Some(cdp::Game {
        title: header.title(),
        serial: header.game_code(),
        sha1: String::new(),
        path: game.path.display().to_string(),
        region: match header.region() {
            nds_cart::Region::Normal => "normal",
            nds_cart::Region::Korea => "korea",
            nds_cart::Region::China => "china",
        }
        .into(),
    })
}

pub(crate) fn cpu(cpu: Cpu) -> cdp::Cpu {
    let name = match cpu {
        Cpu::Arm9 => "ARM9 (ARM946E-S)",
        Cpu::Arm7 => "ARM7 (ARM7TDMI)",
    };
    cdp::Cpu {
        id: cpu.id().into(),
        name: name.into(),
        isa: registers::arm_isa(cpu).into(),
        alternate_isas: vec!["thumb".into()],
        big_endian: false,
        address_bits: 32,
        code_space: cpu.id().into(),
        register_groups: registers::groups(cpu).iter().map(register_group).collect(),
        independently_steppable: true,
        capabilities: Vec::new(),
    }
}

fn register_group(group: &registers::Group) -> cdp::RegisterGroup {
    cdp::RegisterGroup {
        id: group.id.into(),
        name: group.name.into(),
        registers: group
            .registers
            .iter()
            .map(|r| cdp::Register {
                id: r.id.into(),
                name: r.id.to_uppercase(),
                aliases: r.aliases.iter().map(|&a| a.into()).collect(),
                bits: 32,
                kind: register_kind(r.kind).into(),
                writable: r.writable,
                fields: r
                    .fields
                    .iter()
                    .map(|f| cdp::Bitfield {
                        name: f.name.into(),
                        lsb: f.lsb,
                        width: f.width,
                        description: f.description.into(),
                        values: f.values.iter().map(|&(v, n)| (v, n.into())).collect(),
                    })
                    .collect(),
            })
            .collect(),
    }
}

fn register_kind(kind: registers::RegisterKind) -> cdp::RegisterKind {
    use registers::RegisterKind as K;
    match kind {
        K::General => cdp::RegisterKind::General,
        K::ProgramCounter => cdp::RegisterKind::ProgramCounter,
        K::StackPointer => cdp::RegisterKind::StackPointer,
        K::Flags => cdp::RegisterKind::Flags,
        K::Control => cdp::RegisterKind::Control,
    }
}

fn memory_space(machine: &Machine, s: &space::Space) -> cdp::MemorySpace {
    cdp::MemorySpace {
        id: s.id.into(),
        name: s.name.into(),
        kind: match s.kind {
            Kind::Bus => cdp::SpaceKind::CpuBus,
            Kind::Memory => cdp::SpaceKind::Memory,
        }
        .into(),
        size: space::size(&machine.nds, s),
        base: 0,
        writable: s.writable,
        big_endian: false,
        cpus: s.cpus.iter().map(|c| c.id().into()).collect(),
        regions: s
            .regions
            .iter()
            .map(|r| cdp::Region {
                id: r.id.into(),
                name: r.name.into(),
                start: u64::from(r.start),
                length: u64::from(r.length),
                kind: match r.kind {
                    RegionKind::Ram => cdp::RegionKind::Ram,
                    RegionKind::Rom => cdp::RegionKind::Rom,
                    RegionKind::Io => cdp::RegionKind::Io,
                    RegionKind::Device => cdp::RegionKind::Device,
                }
                .into(),
                ..Default::default()
            })
            .collect(),
        watchable: false,
    }
}

fn screens() -> Vec<cdp::Screen> {
    [
        (SCREENS[0], "Top screen", cdp::ScreenPlacement::Above),
        (SCREENS[1], "Bottom screen", cdp::ScreenPlacement::Below),
    ]
    .into_iter()
    .map(|(id, name, placement)| cdp::Screen {
        id: id.into(),
        name: name.into(),
        width: 256,
        height: 192,
        aspect_x: 4,
        aspect_y: 3,
        touch: id == SCREENS[1],
        layout_group: "nds".into(),
        placement: placement.into(),
    })
    .collect()
}

fn input_port() -> cdp::InputPort {
    cdp::InputPort {
        id: PORT.into(),
        name: "Nintendo DS".into(),
        devices: vec![cdp::InputDevice {
            id: DEVICE.into(),
            name: "Built-in controls".into(),
            controls: BUTTONS
                .iter()
                .map(|&(id, name, _)| cdp::InputControl {
                    id: id.into(),
                    name: name.into(),
                    kind: cdp::InputControlKind::Button.into(),
                    min: 0.0,
                    max: 1.0,
                    pressure: false,
                })
                .chain([cdp::InputControl {
                    id: TOUCH.into(),
                    name: "Touch screen".into(),
                    kind: cdp::InputControlKind::Pointer.into(),
                    min: 0.0,
                    max: 0.0,
                    pressure: false,
                }])
                .collect(),
        }],
        current_device: DEVICE.into(),
        accessory_slots: Vec::new(),
    }
}
