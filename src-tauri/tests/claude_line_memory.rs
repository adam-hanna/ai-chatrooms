//! The memory of one stdout line of Claude Code in the parser (#109).
//!
//! A counting global allocator measures the heap that
//! `StreamParser::on_line` takes for hostile lines of each shape: the peak
//! while it runs, and the bytes that its result keeps. The test asserts the
//! bounds that the docs of `StreamParser::on_line` and
//! `protocol::MAX_LINE_VALUES` give.
//!
//! This file is its own crate. Its allocator needs `unsafe`, which the crate
//! lint denies in `src/`. `tests/architecture.rs` reads only `src/`. The file
//! has one test, so that no other test allocates at the same time.
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use ai_chatrooms::drivers::DriverEvent;
use ai_chatrooms::drivers::claude::parser::{
    Parsed, StreamParser, models_from_initialize, route_from_account,
};
use ai_chatrooms::drivers::claude::protocol::{
    MAX_KEPT_VALUE_BYTES, MAX_LINE_BYTES, MAX_LINE_VALUES, MAX_PROBLEMS_PER_LINE, ProtocolError,
};
use ai_chatrooms::model::{InputId, Route};

/// Counts the live heap bytes and their peak. A `realloc` that grows counts
/// the old and the new block together, because the allocator can move it.
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn grow(bytes: usize) {
    let live = LIVE.fetch_add(bytes, Relaxed) + bytes;
    PEAK.fetch_max(live, Relaxed);
}

// SAFETY: each method forwards to `System` with the same arguments, and only
// adds counters.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller keeps the contract of `GlobalAlloc::alloc`.
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            grow(layout.size());
        }
        pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller keeps the contract of `GlobalAlloc::alloc_zeroed`.
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if !pointer.is_null() {
            grow(layout.size());
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: the caller keeps the contract of `GlobalAlloc::dealloc`.
        unsafe { System.dealloc(pointer, layout) };
        LIVE.fetch_sub(layout.size(), Relaxed);
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller keeps the contract of `GlobalAlloc::realloc`.
        let moved = unsafe { System.realloc(pointer, layout, new_size) };
        if !moved.is_null() {
            let old = layout.size();
            if new_size >= old {
                // The old block and the new block can live at the same time.
                PEAK.fetch_max(LIVE.load(Relaxed) + new_size, Relaxed);
                grow(new_size - old);
            } else {
                LIVE.fetch_sub(old - new_size, Relaxed);
            }
        }
        moved
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const MIB: usize = 1024 * 1024;

struct Measure {
    name: &'static str,
    line: usize,
    peak: usize,
    kept: usize,
    parsed: Vec<Parsed>,
}

fn measure(name: &'static str, line: String) -> Measure {
    let mut parser = StreamParser::new();
    parser.on_prompt(&InputId::from("in-1")).unwrap();
    // The turn of the prompt starts at its `started` line (issue #201).
    parser.on_line(r#"{"type":"command_lifecycle","command_uuid":"in-1","state":"started"}"#);
    assert!(parser.running_turn().is_some());
    let base = LIVE.load(Relaxed);
    PEAK.store(base, Relaxed);
    let parsed = parser.on_line(&line);
    let peak = PEAK.load(Relaxed).saturating_sub(base);
    let kept = LIVE.load(Relaxed).saturating_sub(base);
    Measure {
        name,
        line: line.len(),
        peak,
        kept,
        parsed,
    }
}

/// `head`, the character `fill` many times, `tail`, and `end`: exactly
/// `MAX_LINE_BYTES` bytes.
fn padded(head: &str, fill: &str, tail: &str, end: &str) -> String {
    let free = MAX_LINE_BYTES - head.len() - tail.len() - end.len();
    let mut line = String::with_capacity(MAX_LINE_BYTES);
    line.push_str(head);
    line.push_str(&fill.repeat(free / fill.len()));
    line.push_str(&" ".repeat(free % fill.len()));
    line.push_str(tail);
    line.push_str(end);
    assert_eq!(line.len(), MAX_LINE_BYTES);
    line
}

/// `count` nested one-key objects `{"a":{"a":...0}}` of `depth`, separated by
/// commas.
fn nested(depth: usize, count: usize) -> String {
    let one = format!("{}0{}", r#"{"a":"#.repeat(depth), "}".repeat(depth));
    vec![one; count].join(",")
}

fn events(parsed: &[Parsed]) -> usize {
    parsed
        .iter()
        .filter(|item| matches!(item, Parsed::Event(_)))
        .count()
}

fn invalid(parsed: &[Parsed]) -> usize {
    parsed
        .iter()
        .filter(|item| matches!(item, Parsed::Invalid(_)))
        .count()
}

/// One hostile line and the bounds of its heap above the line, in MiB: the
/// peak while `on_line` runs and the bytes that its result keeps. Each bound
/// is near the measured value, so that one more copy of a value breaks it.
struct Shape {
    name: &'static str,
    line: String,
    peak_mib: f64,
    kept_mib: f64,
}

fn shape(name: &'static str, line: String, peak_mib: f64, kept_mib: f64) -> Shape {
    Shape {
        name,
        line,
        peak_mib,
        kept_mib,
    }
}

const TOOL_HEAD: &str = r#"{"type":"assistant","message":{"id":"m","model":"m","content":[{"type":"tool_use","id":"t","name":"B","input":["#;
const TOOL_TAIL: &str = r#"]}]},"parent_tool_use_id":null}"#;
const USER_HEAD: &str = r#"{"type":"user","message":{"role":"user","content":["#;
const BLOCK_HEAD: &str = r#"{"type":"assistant","message":{"id":"m","content":["#;
const CONTROL_HEAD: &str =
    r#"{"type":"control_response","response":{"subtype":"success","request_id":"r","response":{"#;

/// A tool input `[...]` of `body`, with no pad.
fn tool_input(body: &str) -> String {
    format!("{TOOL_HEAD}{body}{TOOL_TAIL}")
}

/// A tool input `[body, "xxx..."]` padded to the maximum size.
fn tool_input_padded(body: &str, escape: bool) -> String {
    let head = format!("{TOOL_HEAD}{body},\"");
    padded(
        &head,
        "x",
        if escape { "\\n" } else { "" },
        &format!("\"{TOOL_TAIL}"),
    )
}

/// The recorded `initialize` reply with its `commands` repeated to `count`
/// rows, in the key order of the CLI (`commands` before `models` and
/// `account`).
fn initialize_reply(count: usize) -> String {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/claude-2.1.335/turn-control/initialize/stdout.jsonl"
    );
    let line = std::fs::read_to_string(path).unwrap();
    let line = line.lines().next().unwrap();
    // The rows of `commands` are the text between `"commands":[` and the next
    // `],"agents"`.
    let start = line.find(r#""commands":["#).unwrap() + r#""commands":["#.len();
    let end = line[start..].find(r#"],"agents""#).unwrap() + start;
    let rows = &line[start..end];
    let mut many = String::from(rows);
    let mut rows_now = 70;
    while rows_now < count {
        many.push(',');
        many.push_str(rows);
        rows_now += 70;
    }
    format!("{}{}{}", &line[..start], many, &line[end..])
}

fn shapes() -> Vec<Shape> {
    let text_head = r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":""#;
    let text_tail = r#""}},"parent_tool_use_id":null}"#;
    let thinking_head = r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":""#;
    // #490: a result over the 256 KiB of a stored result.
    let large_result = |bytes: usize| {
        format!(
            r#"{{"type":"tool_result","tool_use_id":"r","content":"{}"}}"#,
            "z".repeat(bytes)
        )
    };
    let ids: Vec<String> = (0..2040)
        .map(|index| {
            format!(
                r#"{{"type":"tool_use","id":"{}{index:05}","name":"B","input":[1]}}"#,
                "i".repeat(250)
            )
        })
        .collect();
    let calls: Vec<String> = (0..1024)
        .map(|index| {
            format!(r#"{{"type":"tool_use","id":"t{index}","name":"B","input":{{"a":"b"}}}}"#)
        })
        .collect();
    let lines: Vec<String> = (0..70_000).map(|i| format!("\"+line {i}\"")).collect();
    let long_result = format!(
        r#"{{"type":"tool_result","tool_use_id":"r","content":"{}"}}"#,
        "z".repeat(MAX_LINE_BYTES / (MAX_LINE_VALUES / 4) - 64)
    );
    let long_block = format!(
        r#"{{"type":"text","text":"{}"}}"#,
        "y".repeat(MAX_LINE_BYTES / (MAX_LINE_VALUES / 4) - 64)
    );
    let big_parts = format!(
        r#"{{"type":"tool_result","tool_use_id":"r","content":[{}]}}"#,
        vec![format!(r#"{{"type":"text","text":"{}"}}"#, "p".repeat(8000)); 2700].join(",")
    );
    let nested_lists = format!("{}0{}", "[".repeat(120), "]".repeat(120));
    vec![
        // Texts. The text of a delta is the reply: it is kept whole.
        shape("text", padded(text_head, "x", "", text_tail), 33.0, 32.5),
        shape(
            "text, one escape",
            padded(text_head, "x", "\\n", text_tail),
            97.0,
            32.5,
        ),
        shape(
            "text, escapes",
            padded(text_head, "xxxxxxx\\n", "", text_tail),
            61.0,
            29.0,
        ),
        // #490: a thinking delta is kept whole too, as a text delta.
        shape(
            "thinking",
            padded(thinking_head, "x", "", text_tail),
            33.0,
            32.5,
        ),
        // Tool inputs: each is cut at the budget of 1 MiB.
        shape(
            "tool input, nested objects",
            tool_input(&nested(100, 648)),
            1.6,
            1.2,
        ),
        shape(
            "tool input, flat objects",
            tool_input(&nested(1, 32_000)),
            1.6,
            1.2,
        ),
        shape(
            "tool input, nested objects, pad",
            tool_input_padded(&nested(100, 648), false),
            1.6,
            1.2,
        ),
        shape(
            "tool input, nested, pad, escape",
            tool_input_padded(&nested(100, 648), true),
            1.6,
            1.2,
        ),
        shape(
            "tool input, many scalars",
            tool_input(&vec!["0"; 2_000_000].join(",")),
            1.6,
            1.2,
        ),
        shape(
            "tool input, many scalars, pad",
            tool_input_padded(&vec!["0"; 2_000_000].join(","), false),
            1.6,
            1.2,
        ),
        shape(
            "tool input, many strings",
            tool_input(&vec![r#""ab""#; 1_000_000].join(",")),
            1.6,
            1.2,
        ),
        shape(
            "tool input, nested lists",
            tool_input(&vec![nested_lists.as_str(); 4000].join(",")),
            1.6,
            1.2,
        ),
        shape(
            "tool input, many keys",
            tool_input(&format!(
                "{{{}}}",
                (0..400_000)
                    .map(|i| format!(r#""k{i}":1"#))
                    .collect::<Vec<_>>()
                    .join(",")
            )),
            1.6,
            1.2,
        ),
        shape(
            "tool input, key of 8 MiB",
            tool_input(&format!(r#"{{"{}":1}}"#, "k".repeat(8 * MIB))),
            1.6,
            1.2,
        ),
        shape(
            "2 040 calls, IDs of 255 bytes",
            format!("{BLOCK_HEAD}{}]}}}}", ids.join(",")),
            3.2,
            1.6,
        ),
        shape(
            "many tool calls, long name",
            padded(
                &format!(
                    r#"{{"type":"assistant","message":{{"id":"m","content":[{},{{"type":"tool_use","id":"t","input":{{}},"name":""#,
                    calls.join(",")
                ),
                "n",
                "",
                r#""}]}}"#,
            ),
            1.8,
            1.0,
        ),
        // Keys that no reader uses cost nothing.
        shape(
            "unused key, nested objects, pad",
            padded(
                &format!(
                    r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"t","content":"ok"}}]}},"tool_use_result":[{},""#,
                    nested(100, 648)
                ),
                "x",
                "",
                "\"]}",
            ),
            0.1,
            0.1,
        ),
        shape(
            "diff of 70 000 lines",
            format!(
                r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"t","content":"ok"}}]}},"tool_use_result":{{"type":"update","structuredPatch":[{{"oldStart":1,"lines":[{}]}}]}}}}"#,
                lines.join(",")
            ),
            0.1,
            0.1,
        ),
        // Many kept values: the limit `MAX_LINE_VALUES` refuses more.
        shape(
            "bad blocks at the limit",
            format!(
                "{BLOCK_HEAD}{}]}}}}",
                vec!["0"; MAX_LINE_VALUES - 5].join(",")
            ),
            1.4,
            0.1,
        ),
        shape(
            "50 000 bad blocks",
            format!("{BLOCK_HEAD}{}]}}}}", vec!["0"; 50_000].join(",")),
            0.6,
            0.1,
        ),
        shape(
            "5 000 000 bad blocks",
            format!("{BLOCK_HEAD}{}]}}}}", vec!["0"; 5_000_000].join(",")),
            0.6,
            0.1,
        ),
        shape(
            "minimal tool results",
            format!(
                "{USER_HEAD}{}]}}}}",
                vec![r#"{"type":"tool_result","tool_use_id":"r"}"#; MAX_LINE_VALUES / 3 - 4]
                    .join(",")
            ),
            2.4,
            0.45,
        ),
        // #490: a tool result text is cut to 256 KiB. The parse keeps 288 KiB
        // of each one, and the kept bytes of a line are never more than the
        // line: results of up to 256 KiB stay whole ("tool results with long
        // texts").
        shape(
            "one tool result of 32 MiB",
            format!("{USER_HEAD}{}]}}}}", large_result(MAX_LINE_BYTES - 200)),
            0.7,
            0.3,
        ),
        shape(
            "62 tool results of 512 KiB",
            format!(
                "{USER_HEAD}{}]}}}}",
                vec![large_result(MIB / 2); 62].join(",")
            ),
            18.5,
            16.0,
        ),
        // Tool results of 16 KiB each: whole.
        shape(
            "tool results with long texts",
            format!(
                "{USER_HEAD}{}]}}}}",
                vec![long_result; MAX_LINE_VALUES / 4 - 4].join(",")
            ),
            34.5,
            33.0,
        ),
        // #459, issue 5 (c): the text blocks of an `assistant` line. The
        // parse keeps the first 32 KiB of each one; only a subagent gives
        // events, each cut to 16 KiB.
        shape(
            "text blocks of the agent with long texts",
            format!(
                "{BLOCK_HEAD}{}]}}}}",
                vec![long_block.clone(); MAX_LINE_VALUES / 4 - 4].join(",")
            ),
            34.5,
            0.1,
        ),
        shape(
            "text blocks of a subagent with long texts",
            format!(
                "{BLOCK_HEAD}{}]}},\"parent_tool_use_id\":\"toolu_task\"}}",
                vec![long_block; MAX_LINE_VALUES / 4 - 4].join(",")
            ),
            34.5,
            33.0,
        ),
        shape(
            "one tool result, many long parts",
            format!("{USER_HEAD}{big_parts}]}}}}"),
            23.5,
            0.3,
        ),
        shape(
            "result text with escapes",
            padded(
                r#"{"type":"result","is_error":true,"terminal_reason":"api_error","result":""#,
                "\\\"",
                "",
                r#""}"#,
            ),
            25.0,
            0.1,
        ),
        // Control payloads: only the keys that a reader uses.
        shape(
            "control payload, unused key",
            padded(
                &format!(r#"{CONTROL_HEAD}"commands":""#),
                "x",
                "",
                r#""}}}"#,
            ),
            0.1,
            0.1,
        ),
        shape(
            "control payload, many IDs",
            format!(
                r#"{CONTROL_HEAD}"still_queued":[{}]}}}}}}"#,
                vec![r#""uuid-0123456789""#; MAX_LINE_VALUES - 10].join(",")
            ),
            0.6,
            0.45,
        ),
        shape(
            "initialize, 1 000 commands",
            initialize_reply(1000),
            0.2,
            0.1,
        ),
        // Each string that the parse reads is decoded when it has an escape,
        // also a name that the parse then refuses (review round 3, P2-2).
        shape(
            "tool name of 32 MiB, one escape",
            padded(
                r#"{"type":"assistant","message":{"id":"m","content":[{"type":"tool_use","id":"t","input":{},"name":""#,
                "n",
                "\\n",
                r#""}]}}"#,
            ),
            97.0,
            0.1,
        ),
        // A payload keeps up to 8 KiB of `error` for each server.
        shape(
            "mcp_status, 2 000 errors of 16 KB",
            format!(
                r#"{CONTROL_HEAD}"mcpServers":[{}]}}}}}}"#,
                vec![
                    format!(
                        r#"{{"name":"s","status":"failed","error":"{}"}}"#,
                        "e".repeat(16_000)
                    );
                    2000
                ]
                .join(",")
            ),
            18.0,
            18.0,
        ),
    ]
}

#[test]
fn the_memory_of_one_line_has_its_bound() {
    let mut failures = Vec::new();
    let mut results = Vec::new();
    for shape in shapes() {
        let result = measure(shape.name, shape.line);
        let peak = result.peak as f64 / MIB as f64;
        let kept = result.kept as f64 / MIB as f64;
        println!(
            "{:<34} line {:>6.2} MiB, peak {:>7.3} MiB (bound {:>5.1}), kept {:>7.3} MiB (bound {:>5.1}), {} events, {} invalid",
            result.name,
            result.line as f64 / MIB as f64,
            peak,
            shape.peak_mib,
            kept,
            shape.kept_mib,
            events(&result.parsed),
            invalid(&result.parsed),
        );
        if peak > shape.peak_mib {
            failures.push(format!("{}: peak {peak:.3} MiB", result.name));
        }
        if kept > shape.kept_mib {
            failures.push(format!("{}: kept {kept:.3} MiB", result.name));
        }
        if invalid(&result.parsed) > MAX_PROBLEMS_PER_LINE {
            failures.push(format!("{}: too many problems", result.name));
        }
        results.push(result);
    }
    assert!(failures.is_empty(), "{failures:#?}");

    let find = |name: &str| results.iter().find(|result| result.name == name).unwrap();
    // The lines that the parser must still read.
    for name in ["diff of 70 000 lines", "unused key, nested objects, pad"] {
        assert!(
            find(name)
                .parsed
                .iter()
                .any(|item| matches!(item, Parsed::Event(DriverEvent::ToolResult { .. }))),
            "{name}: no tool result"
        );
    }
    assert!(find("text").parsed.iter().any(|item| matches!(
        item,
        Parsed::Event(DriverEvent::TextDelta { text }) if text.len() > MAX_LINE_BYTES - 200
    )));
    assert_eq!(events(&find("2 040 calls, IDs of 255 bytes").parsed), 2040);
    // A cut tool input is smaller than the budget, and the line says so.
    for name in [
        "tool input, nested objects",
        "tool input, many scalars",
        "tool input, key of 8 MiB",
    ] {
        let parsed = &find(name).parsed;
        let Some(Parsed::Event(DriverEvent::ToolCall { input, .. })) = parsed
            .iter()
            .find(|item| matches!(item, Parsed::Event(DriverEvent::ToolCall { .. })))
        else {
            panic!("{name}: no tool call");
        };
        assert!(input.to_string().len() < MAX_KEPT_VALUE_BYTES, "{name}");
        assert!(invalid(parsed) >= 1, "{name}: the cut is not reported");
    }
    // The `initialize` reply keeps the account and the models.
    let Some(Parsed::Control(reply)) = find("initialize, 1 000 commands")
        .parsed
        .iter()
        .find(|item| matches!(item, Parsed::Control(_)))
    else {
        panic!("no control reply");
    };
    let payload = reply.outcome.as_ref().unwrap();
    assert!(route_from_account(&payload["account"], Route::Subscription).is_ok());
    assert!(!models_from_initialize(payload).unwrap().is_empty());
    // A line that keeps too many values is refused as a whole (#140). Its
    // start tells a type of events, so it is not a lost line (#170). The same line with its `type` after the start is lost.
    assert!(
        matches!(
            find("50 000 bad blocks").parsed.as_slice(),
            [Parsed::LostEvents]
        ),
        "{:?}",
        find("50 000 bad blocks").parsed
    );
    let untyped = format!(
        r#"{{"message":{{"id":"m","content":[{}]}},"type":"assistant"}}"#,
        vec!["0"; 50_000].join(",")
    );
    assert!(
        matches!(
            StreamParser::new().on_line(&untyped).as_slice(),
            [Parsed::Lost(ProtocolError::TooManyValues { .. })]
        ),
        "the line with its type after the start is not lost"
    );
}
