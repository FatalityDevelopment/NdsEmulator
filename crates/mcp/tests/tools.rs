//! The MCP tools, called by an MCP client over an in-memory pipe, driving
//! `tests/roms/systest.nds` through a debug server on its own thread.

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

use nds_debug_server::Session;
use nds_mcp::NdsTools;
use rmcp::{
    ServiceExt,
    model::CallToolRequestParams,
    service::{RoleClient, RunningService},
};
use serde_json::{Value, json};

struct Emulator {
    addr: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Emulator {
    fn start() -> Self {
        let mut session = Session::start("127.0.0.1:0".parse().unwrap()).unwrap();
        let rom = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/roms/systest.nds");
        session.machine.load(rom).unwrap();
        let addr = session.server.local_addr().to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                session.run_frame(&flag);
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        Self { addr, stop, thread: Some(thread) }
    }
}

impl Drop for Emulator {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

async fn client(addr: &str, readonly: bool) -> RunningService<RoleClient, ()> {
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    let tools = NdsTools::new(addr, readonly).unwrap();
    tokio::spawn(async move {
        let running = tools.serve(server_io).await.unwrap();
        let _ = running.waiting().await;
    });
    ().serve(client_io).await.unwrap()
}

/// Calls `tool`; returns its text and whether it reported an error.
async fn call(client: &RunningService<RoleClient, ()>, tool: &str, args: Value) -> (String, bool) {
    let Value::Object(args) = args else { panic!("arguments are an object") };
    let result = client
        .call_tool(CallToolRequestParams::new(tool.to_owned()).with_arguments(args))
        .await
        .unwrap();
    let text = result.content.iter().filter_map(|c| c.as_text()).map(|t| t.text.clone()).collect();
    (text, result.is_error == Some(true))
}

#[tokio::test(flavor = "multi_thread")]
async fn tools_drive_the_emulator() {
    let emulator = Emulator::start();
    let client = client(&emulator.addr, false).await;

    let (status, _) = call(&client, "nds_status", json!({})).await;
    assert!(status.starts_with("running"), "{status}");
    let (description, _) = call(&client, "nds_describe", json!({})).await;
    assert!(description.contains("NDST") && description.contains("main-ram"), "{description}");

    // Stop on the ARM9's IRQ vector, then look around.
    let (text, error) =
        call(&client, "nds_set_breakpoint", json!({ "address": "0xFFFF0018" })).await;
    assert!(!error && text.contains("breakpoint at ffff0018 (arm9)"), "{text}");
    let (stop, _) = call(&client, "nds_wait_for_pause", json!({})).await;
    assert!(stop.contains("breakpoint") && stop.contains("arm9 ffff0018"), "{stop}");
    let (registers, _) = call(&client, "nds_registers", json!({})).await;
    assert!(registers.contains(" pc ffff0018") && registers.contains("IRQ"), "{registers}");
    let (listing, _) = call(&client, "nds_disassemble", json!({ "count": 2 })).await;
    assert!(listing.starts_with("ffff0018: "), "{listing}");
    let (list, _) = call(&client, "nds_list_breakpoints", json!({})).await;
    assert!(list.contains("1 hits"), "{list}");
    let id = list.split_whitespace().next().unwrap().to_string();
    call(&client, "nds_remove_breakpoint", json!({ "id": id.parse::<u64>().unwrap() })).await;

    let (stack, error) = call(&client, "nds_call_stack", json!({})).await;
    assert!(!error && stack.starts_with("#0 pc ffff0018"), "{stack}");
    let (text, error) = call(
        &client,
        "nds_set_breakpoint",
        json!({ "address": "0x02000000", "condition": "r0 == 1 && u8[main-ram:0] < 2" }),
    )
    .await;
    assert!(!error && text.contains("if r0 == 1"), "{text}");
    let (text, error) =
        call(&client, "nds_set_breakpoint", json!({ "address": "0", "condition": "r0 ==" })).await;
    assert!(error && text.contains("InvalidArgument"), "{text}");

    let (step, _) = call(&client, "nds_step", json!({ "count": 2 })).await;
    assert!(step.starts_with("arm9 stepped"), "{step}");

    // Memory through one space and back through another.
    let (text, error) = call(
        &client,
        "nds_write_memory",
        json!({ "space": "main-ram", "address": "0x3F0000", "hex": "4e 44 53 00" }),
    )
    .await;
    assert!(!error, "{text}");
    let (dump, _) =
        call(&client, "nds_read_memory", json!({ "address": "0x023F0000", "length": 4 })).await;
    assert!(dump.contains("4e 44 53 00") && dump.contains("|NDS.|"), "{dump}");
    let (text, error) =
        call(&client, "nds_set_register", json!({ "register": "r0", "value": "0x1234" })).await;
    assert!(!error, "{text}");
    let (registers, _) = call(&client, "nds_registers", json!({ "cpu": "arm9" })).await;
    assert!(registers.contains(" r0 00001234"), "{registers}");

    // A write watchpoint on main RAM, by either CPU.
    let (text, error) = call(
        &client,
        "nds_set_watchpoint",
        json!({ "space": "main-ram", "address": "0", "length": 0x40_0000 }),
    )
    .await;
    assert!(!error && text.contains("write watchpoint on 02000000+4194304 (either CPU)"), "{text}");
    call(&client, "nds_resume", json!({})).await;
    let (stop, _) = call(&client, "nds_wait_for_pause", json!({})).await;
    assert!(stop.contains("stopped by watchpoint") && stop.contains("wrote"), "{stop}");

    let (advanced, _) = call(&client, "nds_frame_advance", json!({ "count": 1 })).await;
    assert!(advanced.contains("watchpoint") || advanced.contains("frame advance"), "{advanced}");

    let (text, error) =
        call(&client, "nds_read_memory", json!({ "space": "nope", "address": "0" })).await;
    assert!(error && text.contains("nope"), "{text}");
    let (text, error) = call(&client, "nds_step", json!({ "cpu": "ee" })).await;
    assert!(error && text.contains("arm9"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn screenshots_input_and_readonly() {
    let emulator = Emulator::start();
    let client = client(&emulator.addr, true).await;

    let names: Vec<String> =
        client.list_all_tools().await.unwrap().into_iter().map(|t| t.name.into_owned()).collect();
    assert!(names.iter().any(|n| n == "nds_read_memory"));
    for name in [
        "nds_write_memory",
        "nds_set_register",
        "nds_press",
        "nds_touch",
        "nds_load_state",
        "nds_add_cheat",
        "nds_remove_cheat",
        "nds_enable_cheat",
    ] {
        assert!(!names.iter().any(|n| n == name), "{name} left out");
    }

    let args = json!({ "screen": "bottom" });
    let Value::Object(args) = args else { unreachable!() };
    let result = client
        .call_tool(CallToolRequestParams::new("nds_screenshot").with_arguments(args))
        .await
        .unwrap();
    let text: String =
        result.content.iter().filter_map(|c| c.as_text()).map(|t| t.text.clone()).collect();
    assert!(text.ends_with("256x192"), "{text}");
    assert!(
        result.content.iter().any(|c| c.as_image().is_some_and(|i| i.mime_type == "image/png"))
    );

    let writer = self::client(&emulator.addr, false).await;
    let (text, error) = call(&writer, "nds_press", json!({ "buttons": ["A", "start"] })).await;
    assert!(!error && text == "holding A+start for 6 frames", "{text}");
    let (text, error) = call(&writer, "nds_press", json!({ "buttons": ["cross"] })).await;
    assert!(error && text.contains("cross"), "{text}");
    let (text, error) = call(&writer, "nds_touch", json!({ "x": 100, "y": 50, "frames": 2 })).await;
    assert!(!error && text == "touching (100, 50) for 2 frames", "{text}");
    let (text, error) = call(&writer, "nds_touch", json!({ "x": 100, "y": 192 })).await;
    assert!(error && text.contains("off the"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_server_is_explained() {
    let client = client("127.0.0.1:1", true).await;
    let (text, error) = call(&client, "nds_status", json!({})).await;
    assert!(error && text.contains("--debug-server 127.0.0.1:1"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn searches_and_snapshots() {
    let emulator = Emulator::start();
    let client = client(&emulator.addr, false).await;
    let (_, error) = call(&client, "nds_pause", json!({})).await;
    assert!(!error);
    let write = |hex: &'static str| {
        let client = &client;
        async move {
            let args = json!({ "address": "0x023F0040", "hex": hex });
            let (text, error) = call(client, "nds_write_memory", args).await;
            assert!(!error, "{text}");
        }
    };
    // A pointer to the value, one word in front of it.
    let (_, error) =
        call(&client, "nds_write_memory", json!({ "address": "0x023F0010", "hex": "3c 00 3f 02" }))
            .await;
    assert!(!error);
    write("e8 03 00 00").await; // 1000

    let range = json!({
        "address": "0x3F0000", "length": "0x100", "type": "u32", "value": "1000"
    });
    let (text, error) = call(&client, "nds_search_start", range).await;
    assert!(!error && text == "1 results after 1 scans", "{text}");
    write("d0 07 00 00").await; // 2000
    let next = json!({ "comparison": "increased_by", "value": "1000" });
    let (text, error) = call(&client, "nds_search_next", next).await;
    assert!(!error && text == "1 results after 2 scans", "{text}");
    let (text, error) = call(&client, "nds_search_results", json!({})).await;
    assert!(!error && text.starts_with("003f0040: 000007d0 (was 000007d0)"), "{text}");
    let next = json!({ "comparison": "less", "value": "5" });
    let (text, _) = call(&client, "nds_search_next", next).await;
    assert_eq!(text, "0 results after 3 scans");
    let (text, _) = call(&client, "nds_search_undo", json!({})).await;
    assert_eq!(text, "1 results after 2 scans");
    let (text, error) = call(&client, "nds_search_start", json!({ "type": "u24" })).await;
    assert!(error && text.contains("u24"), "{text}");

    let pointers = json!({ "address": "0x023F0040", "max_depth": 1, "max_offset": "8" });
    let (text, error) = call(&client, "nds_find_pointers", pointers).await;
    assert!(!error && text.lines().any(|l| l == "[023f0010] + 0x4"), "{text}");

    let shot = json!({ "name": "before", "address": "0x3F0000", "length": "0x100" });
    let (text, error) = call(&client, "nds_snapshot", shot).await;
    assert!(!error && text.starts_with("snapshot 1 (256 bytes"), "{text}");
    write("d1 07 00 00").await;
    let (text, error) = call(&client, "nds_snapshot_diff", json!({ "from": "1" })).await;
    assert!(!error && text.starts_with("main-ram:003f0040+1: d0 -> d1"), "{text}");
    let (text, _) = call(&client, "nds_snapshots", json!({})).await;
    assert!(text.starts_with("1 \"before\": 256 bytes"), "{text}");
    let (text, error) = call(&client, "nds_drop_snapshot", json!({ "id": "1" })).await;
    assert!(!error && text == "dropped snapshot 1", "{text}");
    let (text, _) = call(&client, "nds_snapshots", json!({})).await;
    assert_eq!(text, "no snapshots");

    // A save state brings the memory back.
    let (text, error) = call(&client, "nds_save_state", json!({ "slot": 3 })).await;
    assert!(!error && text.starts_with("saved slot 3 ("), "{text}");
    write("00 00 00 00").await;
    let (text, error) = call(&client, "nds_load_state", json!({ "slot": 3 })).await;
    assert!(!error && text == "loaded slot 3", "{text}");
    let (dump, _) =
        call(&client, "nds_read_memory", json!({ "address": "0x023F0040", "length": 4 })).await;
    assert!(dump.contains("d1 07 00 00"), "{dump}");
    let (text, _) = call(&client, "nds_states", json!({})).await;
    assert!(text.starts_with("slot 3: "), "{text}");
    let (text, error) = call(&client, "nds_load_state", json!({ "slot": 4 })).await;
    assert!(error && text.contains("empty"), "{text}");
    let (text, error) = call(&client, "nds_save_state", json!({ "slot": 1, "path": "x" })).await;
    assert!(error && text.contains("not both"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn cheats_code_search_and_traces() {
    let emulator = Emulator::start();
    let client = client(&emulator.addr, false).await;

    // A cheat that writes a word every frame.
    let cheat = json!({ "name": "lives", "code": "Lives\n023F0080 00000063" });
    let (text, error) = call(&client, "nds_add_cheat", cheat).await;
    assert!(!error && text == "cheat \"lives\" added", "{text}");
    call(&client, "nds_frame_advance", json!({})).await;
    let (dump, _) =
        call(&client, "nds_read_memory", json!({ "address": "0x023F0080", "length": 4 })).await;
    assert!(dump.contains("63 00 00 00"), "{dump}");
    let (cheats, _) = call(&client, "nds_cheats", json!({})).await;
    assert!(cheats.starts_with("lives (on, nds-ar):"), "{cheats}");
    let (text, _) =
        call(&client, "nds_enable_cheat", json!({ "id": "lives", "enabled": false })).await;
    assert_eq!(text, "cheat \"lives\" off");
    let (text, _) = call(&client, "nds_remove_cheat", json!({ "id": "lives" })).await;
    assert_eq!(text, "removed cheat \"lives\"");
    let (text, _) = call(&client, "nds_cheats", json!({})).await;
    assert_eq!(text, "no cheats");

    // Who calls 0x023F1010: a bl written at 0x023F1000.
    let bl = json!({ "address": "0x023F1000", "hex": "02 00 00 eb" });
    let (_, error) = call(&client, "nds_write_memory", bl).await;
    assert!(!error);
    let search = json!({ "to": "0x023F1010", "address": "0x023F1000", "length": "0x20" });
    let (text, error) = call(&client, "nds_search_code", search).await;
    assert!(!error && text.lines().next() == Some("023f1000"), "{text}");
    let (text, error) = call(&client, "nds_search_code", json!({})).await;
    assert!(error && text.contains("pattern"), "{text}");

    // An execution trace of a few instructions.
    let trace = json!({ "kind": "execution", "limit": 5 });
    let (text, error) = call(&client, "nds_trace_start", trace).await;
    assert!(!error, "{text}");
    let id = text.split_whitespace().nth(1).unwrap().to_string();
    call(&client, "nds_frame_advance", json!({})).await;
    let (text, _) = call(&client, "nds_trace_stop", json!({ "id": id })).await;
    assert!(text.ends_with("5 records"), "{text}");
    let (records, _) = call(&client, "nds_trace_records", json!({ "id": id, "limit": 2 })).await;
    assert!(records.starts_with("#0 frame") && records.contains("arm9 pc"), "{records}");
    let (text, error) = call(&client, "nds_trace_start", json!({ "kind": "both" })).await;
    assert!(error && text.contains("access or execution"), "{text}");
}
