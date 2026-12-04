//! Storage: the cartridge's save chip as the slot `cart-save`.
//!
//! Its formats are the chip types (`eeprom-512` … `flash-8m`), stored as
//! raw `.sav` files. Inserting a file replaces the chip's contents (while
//! paused, or with no game) and makes it where the save is written;
//! Flush writes a changed chip there now (the server also does every
//! second). The chip cannot be ejected: it is part of the cartridge.

use std::path::PathBuf;

use nds_system::backup::{Backup, SaveType};
use tonic::{Request, Response, Status};

use super::{Cdp, Reply};
use crate::{
    Machine,
    proto::{self as cdp, storage_server::Storage},
};

/// The slot's id.
pub(crate) const SLOT: &str = "cart-save";

/// The slot as Describe and List give it.
pub(crate) fn slot(machine: &Machine) -> cdp::StorageSlot {
    cdp::StorageSlot {
        id: SLOT.into(),
        name: "Cartridge save".into(),
        kind: cdp::StorageKind::CartridgeSave.into(),
        formats: SaveType::ALL
            .into_iter()
            .skip(1)
            .map(|t| cdp::StorageFormat {
                id: t.name().into(),
                name: format_name(t),
                sizes: vec![t.size() as u64],
                extensions: vec![".sav".into()],
            })
            .collect(),
        hot_swap: false,
        current: medium(machine),
        provided_by: String::new(),
    }
}

fn format_name(save_type: SaveType) -> String {
    let size = save_type.size();
    let size = if size >= 1 << 20 {
        format!("{} MiB", size >> 20)
    } else if size >= 1 << 10 {
        format!("{} KiB", size >> 10)
    } else {
        format!("{size} bytes")
    };
    let kind = if save_type.is_flash() {
        "FLASH"
    } else if save_type == SaveType::Fram32K {
        "FRAM"
    } else {
        "EEPROM"
    };
    format!("{kind}, {size}")
}

/// The chip in the slot: none without a game or a chip; an unknown format
/// while the type is being detected.
fn medium(machine: &Machine) -> Option<cdp::StorageMedium> {
    machine.game.as_ref()?;
    let backup = &machine.nds.hw.slot.backup;
    let save_type = backup.save_type();
    if save_type == Some(SaveType::None) {
        return None;
    }
    Some(cdp::StorageMedium {
        path: machine.save_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
        format: save_type.map(|t| t.name().to_string()).unwrap_or_default(),
        size: backup.data().len() as u64,
        read_only: machine.save_path.is_none(),
    })
}

fn check_slot(slot: &str) -> Result<(), Status> {
    match slot {
        "" | SLOT => Ok(()),
        other => Err(Status::not_found(format!("no storage slot {other:?} ({SLOT})"))),
    }
}

fn save_type(format: &str) -> Result<Option<SaveType>, Status> {
    if format.is_empty() {
        return Ok(None);
    }
    match SaveType::from_name(format) {
        Some(SaveType::None) | None => {
            Err(Status::invalid_argument(format!("no save format {format:?}")))
        }
        Some(t) => Ok(Some(t)),
    }
}

/// Puts the save file at `path` in the chip.
fn insert(
    machine: &mut Machine,
    path: PathBuf,
    format: Option<SaveType>,
    read_only: bool,
) -> Result<cdp::StorageMedium, Status> {
    if machine.game.is_some() && machine.debugger.paused().is_none() {
        return Err(Status::failed_precondition(
            "the save chip can only be changed while paused (it is not hot-swappable)",
        ));
    }
    let data =
        std::fs::read(&path).map_err(|e| Status::not_found(format!("{}: {e}", path.display())))?;
    let backup = Backup::with_data(data.clone(), format);
    machine.config.save = Some(data);
    machine.config.save_type = backup.save_type();
    machine.nds.hw.slot.backup = backup;
    machine.save_path = (!read_only).then_some(path);
    medium(machine).ok_or_else(|| Status::failed_precondition("no game is loaded"))
}

#[tonic::async_trait]
impl Storage for Cdp {
    async fn list(&self, _: Request<cdp::ListStorageRequest>) -> Reply<cdp::ListStorageReply> {
        let slots = self.host.call(|m| vec![slot(m)]).await?;
        Ok(Response::new(cdp::ListStorageReply { slots }))
    }

    async fn create(
        &self,
        request: Request<cdp::CreateStorageRequest>,
    ) -> Reply<cdp::CreateStorageReply> {
        let r = request.into_inner();
        check_slot(&r.slot)?;
        let save_type = save_type(&r.format)?
            .ok_or_else(|| Status::invalid_argument("a format is needed to create a save"))?;
        if r.size != 0 && r.size != save_type.size() as u64 {
            return Err(Status::invalid_argument(format!(
                "{save_type} is {} bytes, not {}",
                save_type.size(),
                r.size
            )));
        }
        if r.path.is_empty() {
            return Err(Status::invalid_argument("a path is needed"));
        }
        let path = PathBuf::from(&r.path);
        if path.exists() {
            return Err(Status::already_exists(format!("{} exists", path.display())));
        }
        std::fs::write(&path, vec![0xFF; save_type.size()])
            .map_err(|e| Status::internal(format!("{}: {e}", path.display())))?;
        let blank = cdp::StorageMedium {
            path: r.path.clone(),
            format: save_type.name().into(),
            size: save_type.size() as u64,
            read_only: false,
        };
        if !r.insert {
            return Ok(Response::new(cdp::CreateStorageReply { medium: Some(blank) }));
        }
        let medium = self.host.call(move |m| insert(m, path, Some(save_type), false)).await??;
        self.shared.description_changed();
        Ok(Response::new(cdp::CreateStorageReply { medium: Some(medium) }))
    }

    async fn insert(
        &self,
        request: Request<cdp::InsertStorageRequest>,
    ) -> Reply<cdp::InsertStorageReply> {
        let r = request.into_inner();
        check_slot(&r.slot)?;
        let format = save_type(&r.format)?;
        let path = PathBuf::from(r.path);
        let medium = self.host.call(move |m| insert(m, path, format, r.read_only)).await??;
        self.shared.description_changed();
        Ok(Response::new(cdp::InsertStorageReply { medium: Some(medium) }))
    }

    async fn eject(
        &self,
        request: Request<cdp::EjectStorageRequest>,
    ) -> Reply<cdp::EjectStorageReply> {
        check_slot(&request.into_inner().slot)?;
        Err(Status::failed_precondition("the save chip is part of the cartridge"))
    }

    async fn flush(
        &self,
        request: Request<cdp::FlushStorageRequest>,
    ) -> Reply<cdp::FlushStorageReply> {
        check_slot(&request.into_inner().slot)?;
        self.host
            .call(Machine::flush_save)
            .await?
            .map_err(|e| Status::internal(format!("writing the save: {e}")))?;
        Ok(Response::new(cdp::FlushStorageReply {}))
    }
}
