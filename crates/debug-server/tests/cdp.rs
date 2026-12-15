//! The debug server end to end: a session running `tests/roms/systest.nds`
//! on its own thread, driven by a gRPC client over loopback.

use std::{
    net::SocketAddr,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

use nds_debug_server::{
    Session,
    proto::{
        self as cdp, breakpoints_client::BreakpointsClient, code_client::CodeClient,
        execution_client::ExecutionClient, input_client::InputClient, media_client::MediaClient,
        memory_client::MemoryClient, registers_client::RegistersClient,
        search_client::SearchClient, session_client::SessionClient,
        snapshots_client::SnapshotsClient, state_client::StateClient,
        storage_client::StorageClient, target_client::TargetClient, threads_client::ThreadsClient,
        trace_client::TraceClient,
    },
};
use tokio_stream::StreamExt;
use tonic::transport::Channel;

struct Running {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

/// Starts a session on a free loopback port with systest loaded, running
/// frames until dropped.
fn start() -> Running {
    start_with("systest")
}

/// [`start`] with `tests/roms/<name>.nds`.
fn start_with(name: &str) -> Running {
    let mut session = Session::start("127.0.0.1:0".parse().unwrap()).unwrap();
    let rom = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../tests/roms/{name}.nds"));
    session.machine.load(rom).unwrap();
    let addr = session.server.local_addr();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let thread = std::thread::spawn(move || {
        while !flag.load(Ordering::Relaxed) {
            session.run_frame(&flag);
            // Roughly real time, so the test sees running frames.
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    Running { addr, stop, thread: Some(thread) }
}

async fn channel(addr: SocketAddr) -> Channel {
    Channel::from_shared(format!("http://{addr}")).unwrap().connect().await.unwrap()
}

#[tokio::test]
async fn a_client_drives_the_console() {
    let running = start();
    let channel = channel(running.addr).await;
    let mut target = TargetClient::new(channel.clone());
    let mut session = SessionClient::new(channel.clone());
    let mut execution = ExecutionClient::new(channel.clone());
    let mut breakpoints = BreakpointsClient::new(channel.clone());
    let mut memory = MemoryClient::new(channel.clone());
    let mut registers = RegistersClient::new(channel.clone());
    let mut code = CodeClient::new(channel.clone());

    let hello = target
        .hello(cdp::HelloRequest { client: "test".into(), protocol_versions: vec!["1.0".into()] })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        (hello.protocol_version.as_str(), hello.emulator_name.as_str()),
        ("1.0", "NdsEmulator")
    );
    assert!(hello.services.contains(&"consoledbg.v1.Memory".to_string()));

    let description = target.describe(cdp::DescribeRequest {}).await.unwrap().into_inner();
    assert_eq!(description.system.unwrap().id, "nds");
    assert_eq!(description.game.unwrap().serial, "NDST");
    let cpus: Vec<_> = description.cpus.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(cpus, ["arm9", "arm7"]);
    assert_eq!(description.screens.len(), 2);
    let cart = description.spaces.iter().find(|s| s.id == "cart-rom").unwrap();
    assert!(cart.size > 0);

    let mut events = session.events(cdp::EventsRequest { after: 0 }).await.unwrap().into_inner();

    // A breakpoint on the ARM9's IRQ vector stops the running console.
    let set = breakpoints
        .set(cdp::SetBreakpointRequest {
            breakpoint: Some(cdp::Breakpoint {
                kind: cdp::BreakpointKind::Execute.into(),
                cpu: "arm9".into(),
                address: Some(cdp::Address { space: "arm9".into(), address: 0xFFFF_0018 }),
                enabled: true,
                ..Default::default()
            }),
        })
        .await
        .unwrap()
        .into_inner()
        .breakpoint
        .unwrap();
    let paused = loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.next())
            .await
            .expect("no event")
            .unwrap()
            .unwrap();
        if let Some(cdp::event::Kind::Paused(pause)) = event.kind {
            break pause;
        }
    };
    assert_eq!(paused.reason, cdp::PauseReason::Breakpoint as i32);
    assert_eq!(paused.breakpoint_id, Some(set.id));
    assert_eq!(paused.pcs["arm9"], 0xFFFF_0018);

    let status = session.status(cdp::StatusRequest {}).await.unwrap().into_inner();
    assert_eq!(status.state, cdp::RunState::Paused as i32);

    // Registers and disassembly where it stopped.
    let read = registers
        .read(cdp::ReadRegistersRequest { cpu: "arm9".into(), groups: vec!["gpr".into()] })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(read.values["pc"].u64, Some(0xFFFF_0018));
    assert_eq!(read.isa, "arm-v5te");
    let listing = code
        .disassemble(cdp::DisassembleRequest {
            cpu: "arm9".into(),
            count: 2,
            before: 1,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    let addresses: Vec<_> = listing.instructions.iter().map(|i| i.address).collect();
    assert_eq!(addresses, [0xFFFF_0014, 0xFFFF_0018, 0xFFFF_001C]);
    assert!(listing.instructions.iter().all(|i| i.hint.is_empty()), "hints only when asked");
    let hinted = code
        .disassemble(cdp::DisassembleRequest {
            cpu: "arm9".into(),
            count: 2,
            before: 1,
            hints: cdp::HintLevel::Full.into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(hinted.instructions.len(), 3);

    // Step into the IRQ code.
    breakpoints.remove(cdp::RemoveBreakpointRequest { id: set.id }).await.unwrap();
    let step = execution
        .step(cdp::StepRequest { cpu: "arm9".into(), kind: cdp::StepKind::Into.into(), count: 1 })
        .await
        .unwrap()
        .into_inner()
        .pause
        .unwrap();
    assert_eq!(step.reason, cdp::PauseReason::Step as i32);
    assert_ne!(step.pcs["arm9"], 0xFFFF_0018);

    // Memory: write main RAM through one space, read it through another.
    memory
        .write(cdp::WriteMemoryRequest {
            address: Some(cdp::Address { space: "main-ram".into(), address: 0x3F_0000 }),
            data: vec![1, 2, 3, 4],
        })
        .await
        .unwrap();
    let read = memory
        .read(cdp::ReadMemoryRequest {
            range: Some(cdp::AddressRange {
                space: "arm7".into(),
                address: 0x023F_0000,
                length: 4,
            }),
            peek: true,
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(read.data, [1, 2, 3, 4]);
    assert!(
        memory
            .read(cdp::ReadMemoryRequest {
                range: Some(cdp::AddressRange { space: "nope".into(), address: 0, length: 1 }),
                peek: true,
            })
            .await
            .is_err()
    );

    // Two frames, then running again.
    let advanced =
        execution.frame_advance(cdp::FrameAdvanceRequest { count: 2 }).await.unwrap().into_inner();
    assert_eq!(advanced.pause.unwrap().reason, cdp::PauseReason::FrameAdvance as i32);
    execution.resume(cdp::ResumeRequest {}).await.unwrap();
    let status = session.status(cdp::StatusRequest {}).await.unwrap().into_inner();
    assert_eq!(status.state, cdp::RunState::Running as i32);
    assert!(status.game_loaded);
}

#[tokio::test]
async fn frames_screenshots_and_input() {
    let running = start();
    let channel = channel(running.addr).await;
    let mut media = MediaClient::new(channel.clone());
    let mut input = InputClient::new(channel.clone());

    let mut frames = media
        .frames(cdp::FramesRequest { format: cdp::ImageFormat::Rgba8.into(), ..Default::default() })
        .await
        .unwrap()
        .into_inner();
    let mut screens = Vec::new();
    while screens.len() < 4 {
        let frame = tokio::time::timeout(Duration::from_secs(10), frames.next())
            .await
            .expect("no frame")
            .unwrap()
            .unwrap();
        assert_eq!((frame.width, frame.height, frame.data.len()), (256, 192, 256 * 192 * 4));
        screens.push(frame.screen);
    }
    assert_eq!(screens[..2], ["top", "bottom"]);

    let png = media
        .screenshot(cdp::ScreenshotRequest {
            screen: String::new(),
            format: cdp::ImageFormat::Png.into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!((png.width, png.height, &png.data[1..4]), (256, 384, &b"PNG"[..]));
    assert!(
        media
            .screenshot(cdp::ScreenshotRequest { screen: "side".into(), format: 0 })
            .await
            .is_err()
    );

    input
        .set(cdp::SetInputRequest {
            port: "builtin".into(),
            controls: [("a".to_string(), 1.0)].into(),
            frames: 2,
            ..Default::default()
        })
        .await
        .unwrap();
    let wrong = input
        .set(cdp::SetInputRequest {
            controls: [("cross".to_string(), 1.0)].into(),
            ..Default::default()
        })
        .await;
    assert_eq!(wrong.unwrap_err().code(), tonic::Code::InvalidArgument);
    input.release(cdp::ReleaseInputRequest { port: String::new() }).await.unwrap();
}

#[tokio::test]
async fn watchpoints_report_the_access() {
    let running = start();
    let channel = channel(running.addr).await;
    let mut session = SessionClient::new(channel.clone());
    let mut breakpoints = BreakpointsClient::new(channel.clone());
    let mut execution = ExecutionClient::new(channel.clone());
    let mut events = session.events(cdp::EventsRequest { after: 0 }).await.unwrap().into_inner();

    // Either CPU writing main RAM stops the console.
    let set = breakpoints
        .set(cdp::SetBreakpointRequest {
            breakpoint: Some(cdp::Breakpoint {
                kind: cdp::BreakpointKind::Write.into(),
                address: Some(cdp::Address { space: "main-ram".into(), address: 0 }),
                length: 0x40_0000,
                enabled: true,
                ..Default::default()
            }),
        })
        .await
        .unwrap()
        .into_inner()
        .breakpoint
        .unwrap();
    assert_eq!(set.kind, cdp::BreakpointKind::Write as i32);
    assert_eq!((set.cpu.as_str(), set.address.as_ref().unwrap().address), ("", 0x0200_0000));
    let paused = loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.next())
            .await
            .expect("no event")
            .unwrap()
            .unwrap();
        if let Some(cdp::event::Kind::Paused(pause)) = event.kind {
            break pause;
        }
    };
    assert_eq!(paused.reason, cdp::PauseReason::Watchpoint as i32);
    assert_eq!(paused.breakpoint_id, Some(set.id));
    let access = paused.access.unwrap();
    assert!(access.write);
    assert_eq!(paused.cpu, access.cpu);
    let address = access.address.unwrap().address;
    assert_eq!(address >> 24, 0x02, "{address:#x}");
    assert_eq!(access.value.unwrap().bytes.len(), access.length as usize);

    // A watchpoint needs a length, and either CPU's only on shared addresses.
    let bad = |length, cpu: &str, space: &str| cdp::SetBreakpointRequest {
        breakpoint: Some(cdp::Breakpoint {
            kind: cdp::BreakpointKind::Read.into(),
            cpu: cpu.into(),
            address: Some(cdp::Address { space: space.into(), address: 0 }),
            length,
            ..Default::default()
        }),
    };
    for request in [bad(0, "arm9", "main-ram"), bad(4, "", "dtcm")] {
        let error = breakpoints.set(request).await.unwrap_err();
        assert_eq!(error.code(), tonic::Code::InvalidArgument);
    }
    breakpoints.remove(cdp::RemoveBreakpointRequest { id: set.id }).await.unwrap();
    execution.resume(cdp::ResumeRequest {}).await.unwrap();
}

#[tokio::test]
async fn traces_record_main_ram_accesses_while_running() {
    let running = start();
    let channel = channel(running.addr).await;
    let mut target = TargetClient::new(channel.clone());
    let mut trace = TraceClient::new(channel.clone());
    let description = target.describe(cdp::DescribeRequest {}).await.unwrap().into_inner();
    for capability in ["trace.access", "trace.execution"] {
        assert!(description.capabilities.iter().any(|c| c == capability), "{capability}");
    }

    // Every access to main RAM, by either CPU, for a moment; the console keeps running.
    let id = trace
        .start(cdp::StartTraceRequest {
            kind: cdp::TraceKind::Access.into(),
            ranges: vec![cdp::AddressRange {
                space: "main-ram".into(),
                address: 0,
                length: 0x40_0000,
            }],
            limit: 1000,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner()
        .id;
    // Traced frames run slowly in a debug build: wait for the first records.
    for _ in 0..200 {
        let first = trace
            .records(cdp::TraceRecordsRequest { id: id.clone(), offset: 0, limit: 1 })
            .await
            .unwrap()
            .into_inner()
            .collect::<Vec<_>>()
            .await;
        if !first.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let kept =
        trace.stop(cdp::StopTraceRequest { id: id.clone() }).await.unwrap().into_inner().records;
    assert!(kept > 0, "systest touches main RAM every frame");
    let records: Vec<cdp::TraceRecord> = trace
        .records(cdp::TraceRecordsRequest { id: id.clone(), offset: 0, limit: 10 })
        .await
        .unwrap()
        .into_inner()
        .collect::<Result<_, _>>()
        .await
        .unwrap();
    assert_eq!(records.len(), kept.min(10) as usize);
    for (i, r) in records.iter().enumerate() {
        assert_eq!(r.index, i as u64);
        let access = r.access.as_ref().unwrap();
        let at = access.address.as_ref().unwrap();
        assert_eq!(at.space, r.cpu);
        assert_eq!(at.address >> 22, 0x0200_0000 >> 22, "{:#x}", at.address);
        assert_eq!(access.value.as_ref().unwrap().bytes.len(), access.length as usize);
    }

    // An execution trace of the ARM9 alone, with coverage.
    let id = trace
        .start(cdp::StartTraceRequest {
            kind: cdp::TraceKind::Execution.into(),
            cpus: vec!["arm9".into()],
            limit: 100,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner()
        .id;
    let mut coverage = Vec::new();
    for _ in 0..200 {
        coverage = trace
            .coverage(cdp::CoverageRequest { id: id.clone() })
            .await
            .unwrap()
            .into_inner()
            .entries;
        if !coverage.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    trace.stop(cdp::StopTraceRequest { id }).await.unwrap();
    assert!(!coverage.is_empty());
    assert!(coverage.iter().all(|e| e.cpu == "arm9" && e.count > 0));

    // An access trace needs ranges; a memory off a bus needs its CPU.
    for request in [
        cdp::StartTraceRequest { kind: cdp::TraceKind::Access.into(), ..Default::default() },
        cdp::StartTraceRequest {
            kind: cdp::TraceKind::Access.into(),
            ranges: vec![cdp::AddressRange { space: "dtcm".into(), address: 0, length: 4 }],
            ..Default::default()
        },
    ] {
        assert_eq!(trace.start(request).await.unwrap_err().code(), tonic::Code::InvalidArgument);
    }
}

#[tokio::test]
async fn conditions_step_out_and_call_stacks() {
    let running = start();
    let channel = channel(running.addr).await;
    let mut session = SessionClient::new(channel.clone());
    let mut breakpoints = BreakpointsClient::new(channel.clone());
    let mut execution = ExecutionClient::new(channel.clone());
    let mut threads = ThreadsClient::new(channel.clone());
    let mut target = TargetClient::new(channel.clone());
    let description = target.describe(cdp::DescribeRequest {}).await.unwrap().into_inner();
    for capability in ["breakpoints.condition", "execution.step-out", "call-stack"] {
        assert!(description.capabilities.iter().any(|c| c == capability), "{capability}");
    }

    let breakpoint = |condition: &str| cdp::SetBreakpointRequest {
        breakpoint: Some(cdp::Breakpoint {
            kind: cdp::BreakpointKind::Execute.into(),
            cpu: "arm9".into(),
            address: Some(cdp::Address { space: "arm9".into(), address: 0xFFFF_0018 }),
            condition: condition.into(),
            enabled: true,
            ..Default::default()
        }),
    };
    let bad = breakpoints.set(breakpoint("r0 ==")).await.unwrap_err();
    assert_eq!(bad.code(), tonic::Code::InvalidArgument);
    let bad = breakpoints.set(breakpoint("nope == 1")).await.unwrap_err();
    assert!(bad.message().contains("nope"), "{}", bad.message());

    // The IRQ vector, taken only in IRQ mode (it always is): the condition
    // is checked and echoed.
    let mut events = session.events(cdp::EventsRequest { after: 0 }).await.unwrap().into_inner();
    let set = breakpoints
        .set(breakpoint("(cpsr & 0x1f) == 0x12 && pc == 0xffff0018"))
        .await
        .unwrap()
        .into_inner()
        .breakpoint
        .unwrap();
    assert_eq!(set.condition, "(cpsr & 0x1f) == 0x12 && pc == 0xffff0018");
    let paused = loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.next())
            .await
            .expect("no event")
            .unwrap()
            .unwrap();
        if let Some(cdp::event::Kind::Paused(pause)) = event.kind {
            break pause;
        }
    };
    assert_eq!(paused.breakpoint_id, Some(set.id));
    breakpoints.remove(cdp::RemoveBreakpointRequest { id: set.id }).await.unwrap();

    let stack = threads
        .call_stack(cdp::CallStackRequest { cpu: "arm9".into(), thread: String::new() })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(stack.frames[0].pc, 0xFFFF_0018);
    let listed = threads.list(cdp::ListThreadsRequest { cpu: "arm7".into() }).await.unwrap();
    assert!(listed.into_inner().threads.is_empty());

    // Out of the vector: it has no prologue and `lr` is the interrupted
    // code's, not a call's return, so step out refuses or runs to a return.
    let out = execution
        .step(cdp::StepRequest { cpu: "arm9".into(), kind: cdp::StepKind::Out.into(), count: 1 })
        .await;
    match out {
        Ok(reply) => assert!(reply.into_inner().pause.is_some()),
        Err(status) => assert_eq!(status.code(), tonic::Code::FailedPrecondition),
    }
    execution.resume(cdp::ResumeRequest {}).await.unwrap();
}

#[tokio::test]
async fn searches_pointers_and_snapshots() {
    let running = start();
    let channel = channel(running.addr).await;
    let mut memory = MemoryClient::new(channel.clone());
    let mut search = SearchClient::new(channel.clone());
    let mut snapshots = SnapshotsClient::new(channel.clone());
    let mut execution = ExecutionClient::new(channel.clone());
    execution.pause(cdp::PauseRequest {}).await.unwrap();

    let write = |address: u64, data: &[u8]| cdp::WriteMemoryRequest {
        address: Some(cdp::Address { space: "main-ram".into(), address }),
        data: data.to_vec(),
    };
    // A pointer at 0x3F_0000 to a structure at 0x3F_0100 whose field
    // (+8) holds a 32-bit counter, 12345.
    memory.write(write(0x3F_0000, &0x023F_0100u32.to_le_bytes())).await.unwrap();
    memory.write(write(0x3F_0108, &12345u32.to_le_bytes())).await.unwrap();
    let range = |address, length| cdp::AddressRange { space: "main-ram".into(), address, length };
    let value = |n: u64| Some(cdp::Value { bytes: Vec::new(), u64: Some(n) });

    let snapshot = snapshots
        .take(cdp::TakeSnapshotRequest { ranges: vec![range(0x3F_0000, 0x1000)], name: "a".into() })
        .await
        .unwrap()
        .into_inner();
    let status = search
        .start(cdp::StartSearchRequest {
            ranges: vec![range(0x3F_0000, 0x1_0000)],
            r#type: cdp::ScanValueType::U32.into(),
            comparison: cdp::ScanComparison::Equal.into(),
            value: value(12345),
            aligned: true,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!((status.results, status.scans), (1, 1));
    memory.write(write(0x3F_0108, &12350u32.to_le_bytes())).await.unwrap();
    let status = search
        .next(cdp::NextSearchRequest {
            comparison: cdp::ScanComparison::IncreasedBy.into(),
            value: value(5),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!((status.results, status.scans), (1, 2));
    let results = search
        .results(cdp::SearchResultsRequest { offset: 0, limit: 10 })
        .await
        .unwrap()
        .into_inner();
    let found = &results.results[0];
    assert_eq!(found.address.as_ref().unwrap().address, 0x3F_0108);
    assert_eq!(found.value.as_ref().unwrap().u64, Some(12350));

    let chains = search
        .find_pointers(cdp::FindPointersRequest {
            target: Some(cdp::Address { space: "main-ram".into(), address: 0x3F_0108 }),
            ranges: vec![range(0x3F_0000, 0x1000)],
            max_depth: 1,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner()
        .chains;
    assert_eq!(chains[0].base.as_ref().unwrap().address, 0x023F_0000);
    assert_eq!(chains[0].offsets, [8]);

    // The counter changed since the snapshot.
    let diff = snapshots
        .diff(cdp::DiffSnapshotsRequest { from: snapshot.id.clone(), to: String::new(), limit: 0 })
        .await
        .unwrap()
        .into_inner();
    let change = &diff.changes[0];
    assert_eq!(change.range.as_ref().unwrap().address, 0x3F_0108);
    assert_eq!((change.before[0], change.after[0]), (0x39, 0x3E));
    let history = snapshots
        .history(cdp::SnapshotHistoryRequest { range: Some(range(0x3F_0108, 4)) })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(history.values[0].data, 12345u32.to_le_bytes());
    // The same bytes through the ARM9's bus, at a mirror of main RAM.
    let bus = cdp::AddressRange { space: "arm9".into(), address: 0x027F_0108, length: 4 };
    let history = snapshots
        .history(cdp::SnapshotHistoryRequest { range: Some(bus) })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(history.values[0].data, 12345u32.to_le_bytes());
    snapshots.drop(cdp::DropSnapshotRequest { id: snapshot.id }).await.unwrap();
    let listed = snapshots.list(cdp::ListSnapshotsRequest {}).await.unwrap().into_inner();
    assert!(listed.snapshots.is_empty());

    search.end(cdp::EndSearchRequest {}).await.unwrap();
    let error = search.undo(cdp::UndoSearchRequest {}).await.unwrap_err();
    assert_eq!(error.code(), tonic::Code::FailedPrecondition);
}

#[tokio::test]
async fn the_touch_screen_takes_pointers() {
    // spitest's ARM7 waits for the pen, then turns the touch screen's
    // readings into pixels at RESULT7(3) = 0x0230_010C.
    let running = start_with("spitest");
    let channel = channel(running.addr).await;
    let mut target = TargetClient::new(channel.clone());
    let mut input = InputClient::new(channel.clone());
    let mut memory = MemoryClient::new(channel.clone());

    let description = target.describe(cdp::DescribeRequest {}).await.unwrap().into_inner();
    let touch: Vec<_> = description.screens.iter().map(|s| (s.id.as_str(), s.touch)).collect();
    assert_eq!(touch, [("top", false), ("bottom", true)]);
    let controls = &description.input_ports[0].devices[0].controls;
    assert!(
        controls
            .iter()
            .any(|c| c.id == "touch" && c.kind == i32::from(cdp::InputControlKind::Pointer))
    );
    assert!(description.spaces.iter().any(|s| s.id == "firmware"));

    let wrong = input
        .set(cdp::SetInputRequest {
            pointers: [(
                "touch".to_string(),
                cdp::Pointer { screen: "top".into(), ..Default::default() },
            )]
            .into(),
            ..Default::default()
        })
        .await;
    assert_eq!(wrong.unwrap_err().code(), tonic::Code::InvalidArgument);
    let pen = cdp::Pointer { screen: "bottom".into(), x: 100.0, y: 50.0, pressed: true };
    input
        .set(cdp::SetInputRequest {
            pointers: [("touch".to_string(), pen)].into(),
            ..Default::default()
        })
        .await
        .unwrap();

    let mut results = [0u32; 4];
    for _ in 0..500 {
        let read = memory
            .read(cdp::ReadMemoryRequest {
                range: Some(cdp::AddressRange {
                    space: "main-ram".into(),
                    address: 0x30_0100,
                    length: 16,
                }),
                peek: true,
            })
            .await
            .unwrap()
            .into_inner();
        for (k, word) in read.data.chunks_exact(4).enumerate() {
            results[k] = u32::from_le_bytes(word.try_into().unwrap());
        }
        if results[0] == 0x600D_F00D {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(results[0], 0x600D_F00D, "spitest finished");
    assert_eq!(results[3], 100 | 50 << 16, "touched at (100, 50)");
    input.release(cdp::ReleaseInputRequest { port: String::new() }).await.unwrap();
}

#[tokio::test]
async fn the_save_chip_is_storage() {
    let running = start_with("savetest");
    let channel = channel(running.addr).await;
    let mut execution = ExecutionClient::new(channel.clone());
    let mut storage = StorageClient::new(channel.clone());
    let mut memory = MemoryClient::new(channel.clone());
    let dir = std::env::temp_dir().join(format!("nds-storage-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("game.sav");
    let _ = std::fs::remove_file(&path);

    let slots = storage.list(cdp::ListStorageRequest {}).await.unwrap().into_inner().slots;
    assert_eq!(slots[0].id, "cart-save");
    assert!(slots[0].formats.iter().any(|f| f.id == "flash-512k" && f.sizes == [512 << 10]));

    let create = |insert| cdp::CreateStorageRequest {
        slot: "cart-save".into(),
        format: "eeprom-64k".into(),
        size: 0,
        path: path.display().to_string(),
        insert,
    };
    // Not while running: the chip is not hot-swappable.
    let running_insert = storage.create(create(true)).await.unwrap_err();
    assert_eq!(running_insert.code(), tonic::Code::FailedPrecondition);
    std::fs::remove_file(&path).unwrap();
    execution.pause(cdp::PauseRequest {}).await.unwrap();
    let medium = storage.create(create(true)).await.unwrap().into_inner().medium.unwrap();
    assert_eq!((medium.format.as_str(), medium.size), ("eeprom-64k", 64 << 10));
    assert_eq!(storage.create(create(false)).await.unwrap_err().code(), tonic::Code::AlreadyExists);

    memory
        .write(cdp::WriteMemoryRequest {
            address: Some(cdp::Address { space: "cart-save".into(), address: 0x10 }),
            data: vec![1, 2, 3],
        })
        .await
        .unwrap();
    storage.flush(cdp::FlushStorageRequest { slot: String::new() }).await.unwrap();
    let file = std::fs::read(&path).unwrap();
    assert_eq!((file.len(), &file[0x10..0x13]), (64 << 10, &[1, 2, 3][..]));
    let eject = storage.eject(cdp::EjectStorageRequest { slot: "cart-save".into() }).await;
    assert_eq!(eject.unwrap_err().code(), tonic::Code::FailedPrecondition);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn save_states_go_to_slots_files_and_replies() {
    let running = start_with("gfx3d");
    let channel = channel(running.addr).await;
    let mut target = TargetClient::new(channel.clone());
    let mut session = SessionClient::new(channel.clone());
    let mut execution = ExecutionClient::new(channel.clone());
    // A state is over gRPC's default 4 MiB: clients take the server's limit.
    let mut state = StateClient::new(channel.clone())
        .max_decoding_message_size(nds_debug_server::MAX_MESSAGE_BYTES)
        .max_encoding_message_size(nds_debug_server::MAX_MESSAGE_BYTES);
    let dir = std::env::temp_dir().join(format!("nds-states-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("moment.state");

    let hello = target
        .hello(cdp::HelloRequest { client: "test".into(), protocol_versions: vec![] })
        .await
        .unwrap()
        .into_inner();
    assert!(hello.services.contains(&"consoledbg.v1.State".to_string()));
    let description = target.describe(cdp::DescribeRequest {}).await.unwrap().into_inner();
    for capability in ["state.save", "state.load"] {
        assert!(description.capabilities.contains(&capability.to_string()), "{capability}");
    }

    let save = |target| cdp::SaveStateRequest { target: Some(target), with_screenshot: false };
    let inline = |state: &mut StateClient<Channel>| {
        let request = save(cdp::save_state_request::Target::Inline(true));
        let mut state = state.clone();
        async move { state.save(request).await.unwrap().into_inner().data }
    };
    let load = |source| cdp::LoadStateRequest { source: Some(source) };
    let frame = |session: &mut SessionClient<Channel>| {
        let mut session = session.clone();
        async move { session.status(cdp::StatusRequest {}).await.unwrap().into_inner().frame }
    };

    // Saved while running: to a slot, a file and the reply.
    let saved = state
        .save(save(cdp::save_state_request::Target::Slot(0)))
        .await
        .unwrap()
        .into_inner()
        .state
        .unwrap();
    assert_eq!(saved.slot, Some(0));
    assert!(saved.size > 4 << 20, "main RAM alone is 4 MiB");
    execution.pause(cdp::PauseRequest {}).await.unwrap();
    let at = frame(&mut session).await;
    let moment = inline(&mut state).await;
    assert!(moment.starts_with(nds_system::STATE_MAGIC));
    let written = state
        .save(save(cdp::save_state_request::Target::Path(path.display().to_string())))
        .await
        .unwrap()
        .into_inner()
        .state
        .unwrap();
    assert_eq!(written.size, moment.len() as u64);
    assert_eq!(std::fs::read(&path).unwrap(), moment);

    // Five frames on, then back: paused at the saved moment, and the same
    // five frames again give the same console.
    execution.frame_advance(cdp::FrameAdvanceRequest { count: 5 }).await.unwrap();
    let later = inline(&mut state).await;
    assert_ne!(later, moment);
    state.load(load(cdp::load_state_request::Source::Data(moment.clone()))).await.unwrap();
    let status = session.status(cdp::StatusRequest {}).await.unwrap().into_inner();
    assert_eq!((status.state, status.frame), (cdp::RunState::Paused as i32, at));
    assert_eq!(inline(&mut state).await, moment);
    execution.frame_advance(cdp::FrameAdvanceRequest { count: 5 }).await.unwrap();
    assert_eq!(inline(&mut state).await, later, "a loaded state runs on as the saved one did");

    // From the file, and from the slot saved while running.
    state
        .load(load(cdp::load_state_request::Source::Path(path.display().to_string())))
        .await
        .unwrap();
    assert_eq!(frame(&mut session).await, at);
    state.load(load(cdp::load_state_request::Source::Slot(0))).await.unwrap();
    assert!(frame(&mut session).await <= at);

    let listed = state.list(cdp::ListStatesRequest {}).await.unwrap().into_inner().states;
    assert_eq!(listed.iter().map(|s| s.slot).collect::<Vec<_>>(), [Some(0)]);

    // What does not load leaves the console as it was.
    let before = inline(&mut state).await;
    let garbage = state.load(load(cdp::load_state_request::Source::Data(b"junk".to_vec())));
    assert_eq!(garbage.await.unwrap_err().code(), tonic::Code::FailedPrecondition);
    let empty = state.load(load(cdp::load_state_request::Source::Slot(1))).await;
    assert_eq!(empty.unwrap_err().code(), tonic::Code::NotFound);
    let far = state.save(save(cdp::save_state_request::Target::Slot(10))).await;
    assert_eq!(far.unwrap_err().code(), tonic::Code::OutOfRange);
    assert_eq!(inline(&mut state).await, before);

    // Deleting: slots, and files only if they are states.
    let delete = |target| cdp::DeleteStateRequest { target: Some(target) };
    state.delete(delete(cdp::delete_state_request::Target::Slot(0))).await.unwrap();
    assert!(state.list(cdp::ListStatesRequest {}).await.unwrap().into_inner().states.is_empty());
    let other = dir.join("notes.txt");
    std::fs::write(&other, "not a state").unwrap();
    let refused =
        state.delete(delete(cdp::delete_state_request::Target::Path(other.display().to_string())));
    assert_eq!(refused.await.unwrap_err().code(), tonic::Code::FailedPrecondition);
    state
        .delete(delete(cdp::delete_state_request::Target::Path(path.display().to_string())))
        .await
        .unwrap();
    assert!(!path.exists() && other.exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn the_sound_streams() {
    // soundtest ends with channel 8 playing a square wave panned left.
    let running = start_with("soundtest");
    let channel = channel(running.addr).await;
    let mut target = TargetClient::new(channel.clone());
    let mut media = MediaClient::new(channel.clone());
    let description = target.describe(cdp::DescribeRequest {}).await.unwrap().into_inner();
    assert!(description.capabilities.contains(&"media.audio".to_string()));

    let mut stream = media.audio(cdp::AudioRequest {}).await.unwrap().into_inner();
    let mut heard = false;
    for _ in 0..200 {
        let chunk = tokio::time::timeout(Duration::from_secs(10), stream.next())
            .await
            .expect("no audio")
            .unwrap()
            .unwrap();
        assert_eq!((chunk.sample_rate, chunk.channels), (32_728, 2));
        assert_eq!(chunk.pcm.len() % 4, 0);
        let left: Vec<i16> = chunk
            .pcm
            .chunks_exact(4)
            .map(|frame| i16::from_le_bytes([frame[0], frame[1]]))
            .collect();
        if left.contains(&-0x8000) && left.contains(&0x7FC0) {
            heard = true;
            break;
        }
    }
    assert!(heard, "the square wave was never heard");
}

#[tokio::test]
async fn the_game_prints_to_the_console() {
    // debugout prints through the emulator debug ports from both CPUs; the
    // lines reach Events as console output. A reset makes it print again
    // after the subscription.
    let running = start_with("debugout");
    let channel = channel(running.addr).await;
    let mut session = SessionClient::new(channel.clone());
    let mut execution = ExecutionClient::new(channel.clone());
    let mut events = session.events(cdp::EventsRequest { after: 0 }).await.unwrap().into_inner();
    execution.reset(cdp::ResetRequest { hard: true }).await.unwrap();

    let mut printed: Vec<(String, String)> = Vec::new();
    while printed.len() < 4 {
        let event = tokio::time::timeout(Duration::from_secs(10), events.next())
            .await
            .expect("no console output")
            .unwrap()
            .unwrap();
        if let Some(cdp::event::Kind::Console(out)) = event.kind {
            assert_eq!(out.level, cdp::ConsoleLevel::Info as i32);
            printed.push((out.source, out.text));
        }
    }
    let lines = |source: &str| -> Vec<String> {
        printed.iter().filter(|(s, _)| s == source).map(|(_, text)| text.clone()).collect()
    };
    assert_eq!(lines("arm7"), ["hello from the ARM7\n"]);
    let arm9 = lines("arm9");
    assert_eq!(arm9[..2], ["chars from the ARM9\n", "a string, then its end\n"]);
    assert!(arm9[2].starts_with("r0=0000002A at 0200"), "{}", arm9[2]);
}
