//! Trace: execution traces (trace.execution) and memory access traces
//! (trace.access) of either CPU, kept in the debugger (see
//! [`nds_debug::trace`]) and read back in pages. Ranges are on a CPU's bus
//! (`arm9`, `arm7`), or in a memory with one place on it (`main-ram`, for
//! both CPUs), as watchpoints take them; main RAM's mirrors count as main
//! RAM.

use nds_debug::{
    Cpu,
    trace::{TraceKind, TraceRecord},
};
use tonic::{Request, Response, Status};

use super::{Cdp, Reply, Streamed, cpu, debug::bus_address};
use crate::proto::{self as cdp, trace_server::Trace};

fn trace_id(id: &str) -> Result<u64, Status> {
    id.parse().map_err(|_| Status::not_found(format!("no trace {id:?}")))
}

fn record(r: &TraceRecord) -> cdp::TraceRecord {
    cdp::TraceRecord {
        index: r.index,
        frame: r.frame,
        cpu: r.cpu.id().into(),
        pc: u64::from(r.pc),
        access: r.access.map(|a| cdp::AccessRecord {
            address: Some(cdp::Address { space: r.cpu.id().into(), address: u64::from(a.address) }),
            length: u32::from(a.size),
            write: a.write,
            value: Some(cdp::Value {
                bytes: a.value.to_le_bytes()[..usize::from(a.size).min(4)].to_vec(),
                u64: Some(u64::from(a.value)),
            }),
        }),
        // The DS loads no modules.
        module: String::new(),
        module_offset: 0,
    }
}

#[tonic::async_trait]
impl Trace for Cdp {
    async fn start(&self, request: Request<cdp::StartTraceRequest>) -> Reply<cdp::StartTraceReply> {
        let r = request.into_inner();
        let mut cpus = r.cpus.iter().map(|c| cpu(c)).collect::<Result<Vec<Cpu>, _>>()?;
        // No CPUs given: those whose buses the ranges name (Studio's `arm7 3800000 4`), else both.
        if cpus.is_empty() {
            for c in r.ranges.iter().filter_map(|range| Cpu::from_id(&range.space)) {
                if !cpus.contains(&c) {
                    cpus.push(c);
                }
            }
        }
        let kind = match r.kind() {
            cdp::TraceKind::Access => TraceKind::Access,
            cdp::TraceKind::Execution | cdp::TraceKind::Unspecified => TraceKind::Execution,
        };
        // Ranges as watchpoints take them: on a CPU's bus (its id, or the only CPU traced), or in main RAM
        // for both.
        let only = (cpus.len() == 1).then(|| cpus[0]);
        let mut ranges = Vec::new();
        for range in &r.ranges {
            let on = Cpu::from_id(&range.space).or(only);
            let at = cdp::Address { space: range.space.clone(), address: range.address };
            let lo = bus_address(on, &at)?;
            let length = u32::try_from(range.length.max(1)).unwrap_or(u32::MAX);
            ranges.push((lo, lo.saturating_add(length)));
        }
        if kind == TraceKind::Access && ranges.is_empty() {
            return Err(Status::invalid_argument("an access trace needs ranges to watch"));
        }
        let limit = usize::try_from(r.limit).unwrap_or(usize::MAX);
        let id =
            self.host.call(move |m| m.debugger.start_trace(kind, &cpus, ranges, limit)).await?;
        Ok(Response::new(cdp::StartTraceReply { id: id.to_string() }))
    }

    async fn stop(&self, request: Request<cdp::StopTraceRequest>) -> Reply<cdp::StopTraceReply> {
        let id = trace_id(&request.into_inner().id)?;
        let records = self
            .host
            .call(move |m| m.debugger.stop_trace(id))
            .await?
            .ok_or_else(|| Status::not_found("no such trace"))?;
        Ok(Response::new(cdp::StopTraceReply { records: records as u64 }))
    }

    type RecordsStream = Streamed<cdp::TraceRecord>;

    async fn records(
        &self,
        request: Request<cdp::TraceRecordsRequest>,
    ) -> Reply<Self::RecordsStream> {
        let r = request.into_inner();
        let id = trace_id(&r.id)?;
        let records = self
            .host
            .call(move |m| {
                let t = m.debugger.trace(id)?;
                let limit = if r.limit == 0 { usize::MAX } else { r.limit as usize };
                Some(
                    t.records
                        .iter()
                        .skip(usize::try_from(r.offset).unwrap_or(usize::MAX))
                        .take(limit)
                        .map(record)
                        .collect::<Vec<_>>(),
                )
            })
            .await?
            .ok_or_else(|| Status::not_found("no such trace"))?;
        Ok(Response::new(Box::pin(tokio_stream::iter(records.into_iter().map(Ok)))))
    }

    async fn coverage(&self, request: Request<cdp::CoverageRequest>) -> Reply<cdp::CoverageReply> {
        let id = trace_id(&request.into_inner().id)?;
        let entries = self
            .host
            .call(move |m| {
                let t = m.debugger.trace(id)?;
                let mut entries: Vec<_> = t.coverage.iter().map(|(&k, &n)| (k, n)).collect();
                entries.sort();
                Some(
                    entries
                        .into_iter()
                        .map(|((cpu, address), count)| cdp::CoverageEntry {
                            cpu: cpu.id().into(),
                            address: u64::from(address),
                            count,
                        })
                        .collect(),
                )
            })
            .await?
            .ok_or_else(|| Status::not_found("no such trace"))?;
        Ok(Response::new(cdp::CoverageReply { entries }))
    }
}
