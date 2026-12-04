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
use ai_chatrooms::drivers::claude::parser::{Parsed, StreamParser};
use ai_chatrooms::drivers::claude::protocol::{
    MAX_KEPT_VALUE_BYTES, MAX_LINE_BYTES, MAX_LINE_VALUES, MAX_PROBLEMS_PER_LINE,
};
use ai_chatrooms::model::InputId;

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

/// The bound of the peak heap of `on_line` above the line: three times the
/// line and 16 MiB. For a text with an escape, serde_json decodes into a
/// scratch buffer that grows by doubling (the old and the new buffer can live
/// together), and the parse copies the text out of it. The parsed tree is at
/// most `MAX_LINE_VALUES` values with names of 256 bytes or less, and the
/// budget `MAX_KEPT_VALUE_BYTES`.
fn peak_bound(line: usize) -> usize {
    3 * line + 16 * MIB
}

/// The bound of the heap that the result of `on_line` keeps: the line and
/// 4 MiB.
fn kept_bound(line: usize) -> usize {
    line + 4 * MIB
}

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

#[test]
fn the_memory_of_one_line_has_its_bound() {
    let mut results = Vec::new();
    let text_head = r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":""#;
    let text_tail = r#""}},"parent_tool_use_id":null}"#;
    results.push(measure("text", padded(text_head, "x", "", text_tail)));
    results.push(measure(
        "text, one escape",
        padded(text_head, "x", "\\n", text_tail),
    ));
    results.push(measure(
        "text, escapes",
        padded(text_head, "xxxxxxx\\n", "", text_tail),
    ));

    // A tool input of many nested one-key objects: the worst shape of the
    // round 1 review (each object is a map node of the parse).
    let tool_head = r#"{"type":"assistant","message":{"id":"m","model":"m","content":[{"type":"tool_use","id":"t","name":"B","input":["#;
    let tool_tail = r#"]}]},"parent_tool_use_id":null}"#;
    results.push(measure(
        "tool input, nested objects",
        format!("{tool_head}{}{tool_tail}", nested(100, 648)),
    ));
    results.push(measure(
        "tool input, flat objects",
        format!("{tool_head}{}{tool_tail}", nested(1, 32_000)),
    ));
    let head = format!("{tool_head}{},\"", nested(100, 648));
    results.push(measure(
        "tool input, nested objects, pad",
        padded(&head, "x", "", &format!("\"{tool_tail}")),
    ));
    results.push(measure(
        "tool input, nested, pad, escape",
        padded(&head, "x", "\\n", &format!("\"{tool_tail}")),
    ));
    // Many tool calls, each with a small input, and a long tool name.
    let calls: Vec<String> = (0..MAX_LINE_VALUES / 8)
        .map(|index| {
            format!(r#"{{"type":"tool_use","id":"t{index}","name":"B","input":{{"a":"b"}}}}"#)
        })
        .collect();
    let calls = calls.join(",");
    results.push(measure(
        "many tool calls, long name",
        padded(
            &format!(
                r#"{{"type":"assistant","message":{{"id":"m","content":[{calls},{{"type":"tool_use","id":"t","input":{{}},"name":""#
            ),
            "n",
            "",
            r#""}]}}"#,
        ),
    ));

    // The same nested objects in keys that no reader uses.
    let unused = format!(
        r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"t","content":"ok"}}]}},"tool_use_result":[{},""#,
        nested(100, 648)
    );
    results.push(measure(
        "unused key, nested objects, pad",
        padded(&unused, "x", "", "\"]}"),
    ));
    let lines: Vec<String> = (0..70_000).map(|i| format!("\"+line {i}\"")).collect();
    results.push(measure(
        "diff of 70 000 lines",
        format!(
            r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"t","content":"ok"}}]}},"tool_use_result":{{"type":"update","structuredPatch":[{{"oldStart":1,"lines":[{}]}}]}}}}"#,
            lines.join(",")
        ),
    ));

    // Bad blocks at the limit, and the line of the round 2 review.
    let block_head = r#"{"type":"assistant","message":{"id":"m","content":["#;
    results.push(measure(
        "bad blocks at the limit",
        format!(
            "{block_head}{}]}}}}",
            vec!["0"; MAX_LINE_VALUES - 5].join(",")
        ),
    ));
    results.push(measure(
        "5 000 000 bad blocks",
        format!("{block_head}{}]}}}}", vec!["0"; 5_000_000].join(",")),
    ));

    // Tool results: many minimal blocks, and blocks with long texts.
    let user_head = r#"{"type":"user","message":{"role":"user","content":["#;
    let minimal = r#"{"type":"tool_result","tool_use_id":"r"}"#;
    results.push(measure(
        "minimal tool results",
        format!(
            "{user_head}{}]}}}}",
            vec![minimal; MAX_LINE_VALUES / 3 - 4].join(",")
        ),
    ));
    let long = format!(
        r#"{{"type":"tool_result","tool_use_id":"r","content":"{}"}}"#,
        "z".repeat(MAX_LINE_BYTES / (MAX_LINE_VALUES / 4) - 64)
    );
    results.push(measure(
        "tool results with long texts",
        format!(
            "{user_head}{}]}}}}",
            vec![long; MAX_LINE_VALUES / 4 - 4].join(",")
        ),
    ));
    let parts = format!(
        r#"{{"type":"tool_result","tool_use_id":"r","content":[{}]}}"#,
        vec![r#"{"type":"text","text":"part"}"#; MAX_LINE_VALUES / 3 - 8].join(",")
    );
    results.push(measure(
        "one tool result, many parts",
        format!("{user_head}{parts}]}}}}"),
    ));
    // A `result` text and a control payload of the maximum size.
    results.push(measure(
        "result text with escapes",
        padded(
            r#"{"type":"result","is_error":true,"terminal_reason":"api_error","result":""#,
            "\\\"",
            "",
            r#""}"#,
        ),
    ));
    results.push(measure(
        "control payload",
        padded(
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"r","response":{"a":""#,
            "x",
            "",
            r#""}}}"#,
        ),
    ));

    let mut failures = Vec::new();
    for result in &results {
        println!(
            "{:<34} line {:>6.2} MiB, peak above the line {:>6.2} MiB, kept {:>6.2} MiB, {} events, {} invalid",
            result.name,
            result.line as f64 / MIB as f64,
            result.peak as f64 / MIB as f64,
            result.kept as f64 / MIB as f64,
            events(&result.parsed),
            invalid(&result.parsed),
        );
        if result.peak > peak_bound(result.line) {
            failures.push(format!("{}: peak {} bytes", result.name, result.peak));
        }
        if result.kept > kept_bound(result.line) {
            failures.push(format!("{}: kept {} bytes", result.name, result.kept));
        }
        if invalid(&result.parsed) > MAX_PROBLEMS_PER_LINE {
            failures.push(format!("{}: too many problems", result.name));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");

    // The lines that the parser must still read.
    let find = |name: &str| results.iter().find(|result| result.name == name).unwrap();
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
    // A cut tool input is smaller than the budget and the cut mark.
    let Some(Parsed::Event(DriverEvent::ToolCall { input, .. })) =
        find("tool input, nested objects")
            .parsed
            .iter()
            .find(|item| matches!(item, Parsed::Event(DriverEvent::ToolCall { .. })))
    else {
        panic!("no tool call");
    };
    assert!(input.to_string().len() < MAX_KEPT_VALUE_BYTES);
}
