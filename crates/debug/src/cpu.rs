//! The two CPUs, as the debugger names them.

use nds_arm::{Arm, Model};
use nds_system::{ARM7, ARM9, Nds};

/// One of the DS's CPUs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Cpu {
    /// The ARM946E-S.
    Arm9,
    /// The ARM7TDMI.
    Arm7,
}

impl Cpu {
    /// Both, ARM9 first.
    pub const ALL: [Self; 2] = [Self::Arm9, Self::Arm7];

    /// The index the system uses ([`ARM9`] or [`ARM7`]).
    #[must_use]
    pub fn index(self) -> usize {
        match self {
            Self::Arm9 => ARM9,
            Self::Arm7 => ARM7,
        }
    }

    /// The CPU with system index `index`.
    #[must_use]
    pub fn from_index(index: usize) -> Self {
        if index == ARM9 { Self::Arm9 } else { Self::Arm7 }
    }

    /// The protocol id: `"arm9"` or `"arm7"`.
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::Arm9 => "arm9",
            Self::Arm7 => "arm7",
        }
    }

    /// The CPU with protocol id `id`.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "arm9" => Some(Self::Arm9),
            "arm7" => Some(Self::Arm7),
            _ => None,
        }
    }

    /// Its architecture.
    #[must_use]
    pub fn model(self) -> Model {
        match self {
            Self::Arm9 => Model::Arm9,
            Self::Arm7 => Model::Arm7,
        }
    }

    /// Its state in `nds`.
    #[must_use]
    pub fn arm(self, nds: &Nds) -> &Arm {
        match self {
            Self::Arm9 => &nds.arm9,
            Self::Arm7 => &nds.arm7,
        }
    }

    /// Its state in `nds`, writable.
    pub fn arm_mut(self, nds: &mut Nds) -> &mut Arm {
        match self {
            Self::Arm9 => &mut nds.arm9,
            Self::Arm7 => &mut nds.arm7,
        }
    }
}
