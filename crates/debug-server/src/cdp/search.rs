//! Search (value scans and pointer chains) and Snapshots (copies of
//! memory to compare), kept in the emulator so clients page through
//! results instead of copying memory. One search at a time per server:
//! starting one ends the last. Scans and copies run on the emulation
//! thread between slices.

use nds_debug::{
    search::{self, Compare, Query, SPAN_BYTES, Search as Scan, SearchError, Snapshot, ValueType},
    space::{self, Space},
};
use tonic::{Request, Response, Status};

use super::{Cdp, Reply};
use crate::proto::{
    self as cdp, ScanComparison, ScanValueType, search_server::Search, snapshots_server::Snapshots,
};

/// Results a page returns by default and at most.
const DEFAULT_PAGE: u32 = 100;
const MAX_PAGE: u32 = 10_000;
/// Pointer search limits.
const DEFAULT_DEPTH: u32 = 3;
const MAX_DEPTH: u32 = 6;
const DEFAULT_CHAINS: u32 = 1000;
const MAX_CHAINS: u32 = 100_000;
const DEFAULT_POINTER_OFFSET: u64 = 0x1000;
/// Changes a diff returns by default and at most.
const DEFAULT_CHANGES: u32 = 1000;
const MAX_CHANGES: u32 = 100_000;
/// Bytes an address's history shows at most.
const MAX_HISTORY: u64 = 64;
/// Where main RAM is on both buses.
const MAIN_RAM: u32 = 0x0200_0000;
const MAIN_RAM_SIZE: u64 = 0x40_0000;

fn search_error(error: SearchError) -> Status {
    Status::invalid_argument(error.0)
}

fn value_type(t: ScanValueType) -> ValueType {
    use ScanValueType as T;
    let int = |size, signed| ValueType::Int { size, signed };
    match t {
        T::U8 => int(1, false),
        T::U16 => int(2, false),
        T::U32 | T::Unspecified => int(4, false),
        T::U64 => int(8, false),
        T::I8 => int(1, true),
        T::I16 => int(2, true),
        T::I32 => int(4, true),
        T::I64 => int(8, true),
        T::F32 => ValueType::F32,
        T::F64 => ValueType::F64,
        T::Bytes | T::String => ValueType::Bytes,
    }
}

fn comparison(c: ScanComparison) -> Compare {
    use ScanComparison as C;
    match c {
        C::Equal | C::Unspecified => Compare::Equal,
        C::NotEqual => Compare::NotEqual,
        C::Greater => Compare::Greater,
        C::Less => Compare::Less,
        C::Between => Compare::Between,
        C::Changed => Compare::Changed,
        C::Unchanged => Compare::Unchanged,
        C::Increased => Compare::Increased,
        C::Decreased => Compare::Decreased,
        C::IncreasedBy => Compare::IncreasedBy,
        C::DecreasedBy => Compare::DecreasedBy,
        C::Unknown => Compare::Unknown,
    }
}

/// A value's little-endian bytes (from `u64` when it has none).
fn value_bytes(value: Option<&cdp::Value>) -> Vec<u8> {
    match value {
        Some(v) if !v.bytes.is_empty() => v.bytes.clone(),
        Some(v) => v.u64.map(|n| n.to_le_bytes().to_vec()).unwrap_or_default(),
        None => Vec::new(),
    }
}

fn wire_value(bytes: Vec<u8>) -> cdp::Value {
    let u64 = (bytes.len() <= 8).then(|| {
        let mut word = [0u8; 8];
        word[..bytes.len()].copy_from_slice(&bytes);
        u64::from_le_bytes(word)
    });
    cdp::Value { bytes, u64 }
}

/// A space by id; main RAM when empty.
fn find_space(id: &str) -> Result<&'static Space, Status> {
    let id = if id.is_empty() { "main-ram" } else { id };
    space::find(id).ok_or_else(|| Status::not_found(format!("no memory space {id:?}")))
}

/// The one range a request names (main RAM when none).
fn one_range(ranges: &[cdp::AddressRange]) -> Result<(&'static Space, u64, u64), Status> {
    match ranges {
        [] => Ok((find_space("")?, 0, 0)),
        [r] => Ok((find_space(&r.space)?, r.address, r.length)),
        _ => Err(Status::invalid_argument("name one range")),
    }
}

/// An address as a main RAM offset, from main RAM or a bus address in it.
fn main_ram_offset(space: &str, address: u64) -> Result<u64, Status> {
    let refuse = || Status::invalid_argument("pointer chains are looked for in main RAM");
    match space {
        "main-ram" => (address < MAIN_RAM_SIZE).then_some(address).ok_or_else(refuse),
        "" | "arm9" | "arm7" if address >> 24 == 0x02 => Ok(address & (MAIN_RAM_SIZE - 1)),
        _ => Err(refuse()),
    }
}

fn status(scan: &Scan) -> cdp::SearchStatus {
    cdp::SearchStatus { results: scan.count(), scans: scan.scans() }
}

#[tonic::async_trait]
impl Search for Cdp {
    async fn start(&self, request: Request<cdp::StartSearchRequest>) -> Reply<cdp::SearchStatus> {
        let r = request.into_inner();
        if r.big_endian == Some(true) {
            return Err(Status::invalid_argument("the DS's memory is little-endian"));
        }
        let (space, address, length) = one_range(&r.ranges)?;
        let value_type = value_type(r.r#type());
        let query = Query {
            compare: comparison(r.comparison()),
            value: value_bytes(r.value.as_ref()),
            value_to: value_bytes(r.value_to.as_ref()),
        };
        let aligned = r.aligned;
        let reply = self
            .host
            .call(move |m| {
                m.search = None;
                let range = search::checked_range(&m.nds, space, address, length)?;
                let scan = Scan::start(&mut m.nds, space, range, value_type, &query, aligned)?;
                let reply = status(&scan);
                m.search = Some(scan);
                Ok(reply)
            })
            .await?
            .map_err(search_error)?;
        Ok(Response::new(reply))
    }

    async fn next(&self, request: Request<cdp::NextSearchRequest>) -> Reply<cdp::SearchStatus> {
        let r = request.into_inner();
        let query = Query {
            compare: comparison(r.comparison()),
            value: value_bytes(r.value.as_ref()),
            value_to: value_bytes(r.value_to.as_ref()),
        };
        let reply = self
            .host
            .call(move |m| {
                let scan = m.search.as_mut().ok_or(None)?;
                scan.next(&mut m.nds, &query).map_err(Some)?;
                Ok(status(scan))
            })
            .await?
            .map_err(no_search)?;
        Ok(Response::new(reply))
    }

    async fn undo(&self, _: Request<cdp::UndoSearchRequest>) -> Reply<cdp::SearchStatus> {
        let reply = self
            .host
            .call(|m| {
                let scan = m.search.as_mut().ok_or(None)?;
                scan.undo().map_err(Some)?;
                Ok(status(scan))
            })
            .await?
            .map_err(no_search)?;
        Ok(Response::new(reply))
    }

    async fn results(
        &self,
        request: Request<cdp::SearchResultsRequest>,
    ) -> Reply<cdp::SearchResultsReply> {
        let r = request.into_inner();
        let limit = if r.limit == 0 { DEFAULT_PAGE } else { r.limit.min(MAX_PAGE) } as usize;
        let reply = self
            .host
            .call(move |m| {
                let scan = m.search.as_ref().ok_or(None)?;
                let space = scan.space().id;
                let results = scan
                    .results(&mut m.nds, r.offset, limit)
                    .into_iter()
                    .map(|found| cdp::SearchResult {
                        address: Some(cdp::Address { space: space.into(), address: found.address }),
                        value: Some(wire_value(found.value)),
                        previous: Some(wire_value(found.previous)),
                    })
                    .collect();
                Ok(cdp::SearchResultsReply { results, total: scan.count() })
            })
            .await?
            .map_err(no_search)?;
        Ok(Response::new(reply))
    }

    async fn end(&self, _: Request<cdp::EndSearchRequest>) -> Reply<cdp::EndSearchReply> {
        self.host.call(|m| m.search = None).await?;
        Ok(Response::new(cdp::EndSearchReply {}))
    }

    async fn find_pointers(
        &self,
        request: Request<cdp::FindPointersRequest>,
    ) -> Reply<cdp::FindPointersReply> {
        let r = request.into_inner();
        let target = r.target.ok_or_else(|| Status::invalid_argument("no target given"))?;
        let target = MAIN_RAM + main_ram_offset(&target.space, target.address)? as u32;
        let range = match r.ranges.as_slice() {
            [] => 0..MAIN_RAM_SIZE,
            [range] => {
                let start = main_ram_offset(&range.space, range.address)?;
                start..(start + range.length).min(MAIN_RAM_SIZE)
            }
            _ => return Err(Status::invalid_argument("pointers are looked for in one range")),
        };
        let depth = if r.max_depth == 0 { DEFAULT_DEPTH } else { r.max_depth.min(MAX_DEPTH) };
        let offset = if r.max_offset == 0 { DEFAULT_POINTER_OFFSET } else { r.max_offset };
        let offset = offset.min(u64::from(u32::MAX)) as u32;
        let limit = if r.limit == 0 { DEFAULT_CHAINS } else { r.limit.min(MAX_CHAINS) };
        let chains = self
            .host
            .call(move |m| {
                let main = space::find("main-ram").expect("main RAM is a space");
                search::pointer_chains(
                    &mut m.nds,
                    main,
                    range,
                    MAIN_RAM,
                    search::PointerQuery {
                        target,
                        max_depth: depth as usize,
                        max_offset: offset,
                        limit: limit as usize,
                    },
                )
            })
            .await?;
        let chains = chains
            .into_iter()
            .map(|c| cdp::PointerChain {
                base: Some(cdp::Address { space: "arm9".into(), address: u64::from(c.base) }),
                offsets: c.offsets.into_iter().map(i64::from).collect(),
            })
            .collect();
        Ok(Response::new(cdp::FindPointersReply { chains }))
    }
}

/// `None` (no search started) or the search's own error, as a status.
fn no_search(error: Option<SearchError>) -> Status {
    match error {
        Some(error) => search_error(error),
        None => Status::failed_precondition("no search has been started"),
    }
}

// ── Snapshots ───────────────────────────────────────────────────────────

fn snapshot_info(id: u64, s: &Snapshot) -> cdp::SnapshotInfo {
    cdp::SnapshotInfo {
        id: id.to_string(),
        name: s.name.clone(),
        frame: s.frame,
        bytes: s.data.len() as u64,
        taken_ms: s.taken_ms,
    }
}

fn snapshot_id(id: &str) -> Result<u64, Status> {
    id.parse().map_err(|_| Status::not_found(format!("no snapshot {id:?}")))
}

#[tonic::async_trait]
impl Snapshots for Cdp {
    async fn take(&self, request: Request<cdp::TakeSnapshotRequest>) -> Reply<cdp::SnapshotInfo> {
        let r = request.into_inner();
        let (space, address, length) = one_range(&r.ranges)?;
        let info = self
            .host
            .call(move |m| {
                let range = search::checked_range(&m.nds, space, address, length)?;
                let snapshot = Snapshot::take(&mut m.nds, r.name, space, range);
                let info = |id| snapshot_info(id, &snapshot);
                let id = m.snapshots.add(snapshot.clone())?;
                Ok(info(id))
            })
            .await?
            .map_err(search_error)?;
        Ok(Response::new(info))
    }

    async fn list(&self, _: Request<cdp::ListSnapshotsRequest>) -> Reply<cdp::ListSnapshotsReply> {
        let snapshots = self
            .host
            .call(|m| m.snapshots.iter().map(|(id, s)| snapshot_info(id, s)).collect())
            .await?;
        Ok(Response::new(cdp::ListSnapshotsReply { snapshots }))
    }

    async fn drop(
        &self,
        request: Request<cdp::DropSnapshotRequest>,
    ) -> Reply<cdp::DropSnapshotReply> {
        let id = snapshot_id(&request.into_inner().id)?;
        self.host
            .call(move |m| m.snapshots.remove(id))
            .await?
            .map_err(|e| Status::not_found(e.0))?;
        Ok(Response::new(cdp::DropSnapshotReply {}))
    }

    async fn diff(
        &self,
        request: Request<cdp::DiffSnapshotsRequest>,
    ) -> Reply<cdp::DiffSnapshotsReply> {
        let r = request.into_inner();
        let from = snapshot_id(&r.from)?;
        let to = if r.to.is_empty() { None } else { Some(snapshot_id(&r.to)?) };
        let limit = if r.limit == 0 { DEFAULT_CHANGES } else { r.limit.min(MAX_CHANGES) } as usize;
        let reply = self
            .host
            .call(move |m| {
                let before = m.snapshots.get(from).map_err(|e| Status::not_found(e.0))?;
                let after = match to {
                    None => before.now(&mut m.nds),
                    Some(id) => {
                        let after = m.snapshots.get(id).map_err(|e| Status::not_found(e.0))?;
                        let same = after.space.id == before.space.id
                            && after.base == before.base
                            && after.data.len() == before.data.len();
                        if !same {
                            return Err(Status::invalid_argument(
                                "the snapshots are not of the same range",
                            ));
                        }
                        after.data.clone()
                    }
                };
                let (changes, total) = search::diff(&before.data, &after, limit);
                let side = |data: &[u8], c: &search::Change| {
                    data[c.offset..c.offset + c.length.min(SPAN_BYTES)].to_vec()
                };
                let changes = changes
                    .iter()
                    .map(|c| cdp::SnapshotChange {
                        range: Some(cdp::AddressRange {
                            space: before.space.id.into(),
                            address: before.base + c.offset as u64,
                            length: c.length as u64,
                        }),
                        before: side(&before.data, c),
                        after: side(&after, c),
                    })
                    .collect();
                Ok(cdp::DiffSnapshotsReply { changes, total })
            })
            .await??;
        Ok(Response::new(reply))
    }

    async fn history(
        &self,
        request: Request<cdp::SnapshotHistoryRequest>,
    ) -> Reply<cdp::SnapshotHistoryReply> {
        let range =
            request.into_inner().range.ok_or_else(|| Status::invalid_argument("no range given"))?;
        if range.length == 0 || range.length > MAX_HISTORY {
            return Err(Status::invalid_argument(format!("ask for 1 to {MAX_HISTORY} bytes")));
        }
        let space = find_space(&range.space)?;
        let wanted = range.address..range.address + range.length;
        let values = self
            .host
            .call(move |m| {
                // A range of a CPU's bus also finds the snapshots of the RAM
                // behind it (a snapshot of main RAM holds an ARM9 address).
                let behind = space::backing(&m.nds, space, &wanted);
                m.snapshots
                    .iter()
                    .filter_map(|(id, s)| {
                        let data = if s.space.id == space.id {
                            s.bytes(&wanted)
                        } else {
                            behind
                                .as_ref()
                                .filter(|(b, _)| b.id == s.space.id)
                                .and_then(|(_, r)| s.bytes(r))
                        }?;
                        Some(cdp::SnapshotValue {
                            snapshot: Some(snapshot_info(id, s)),
                            data: data.to_vec(),
                        })
                    })
                    .collect()
            })
            .await?;
        Ok(Response::new(cdp::SnapshotHistoryReply { values }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_and_places() {
        let v = cdp::Value { bytes: Vec::new(), u64: Some(0x1234) };
        assert_eq!(&value_bytes(Some(&v))[..2], [0x34, 0x12]);
        assert!(value_bytes(None).is_empty());
        assert_eq!(wire_value(vec![1, 2]).u64, Some(0x201));
        assert_eq!(wire_value(vec![0; 9]).u64, None);
        assert_eq!(main_ram_offset("arm9", 0x0240_0010).unwrap(), 0x10);
        assert_eq!(main_ram_offset("main-ram", 0x10).unwrap(), 0x10);
        assert!(main_ram_offset("vram", 0).is_err());
        assert_eq!(value_type(ScanValueType::I16), ValueType::Int { size: 2, signed: true });
    }
}
