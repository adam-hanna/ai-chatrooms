//! The memory of one stdout line of `codex app-server` in the codec (#145).
//!
//! A counting global allocator measures the heap that `protocol::parse_line`
//! takes for hostile lines of each shape: the peak while it runs, and the
//! bytes that its result keeps. Each shape has its own bounds near its
//! measured value, so that one more copy of a value breaks a bound. The doc of
//! `parse_line` gives the numbers.
//!
//! This file is its own crate. Its allocator needs `unsafe`, which the crate
//! lint denies in `src/`. `tests/architecture.rs` reads only `src/`. The
//! Claude parser (PR #124) uses the same pattern in
//! `tests/claude_line_memory.rs`. The file has one test, so that no other
//! test allocates at the same time.
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use ai_chatrooms::drivers::codex::protocol::{
    Incoming, MAX_LINE_BYTES, ProtocolError, parse_line, server_names_from_config_read,
};
use ai_chatrooms::drivers::codex::server::CUT_MARK;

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

/// The longest ID that the codec keeps (`protocol::MAX_ID_BYTES`). The test
/// names the number, so that it also builds against the codec before #145.
const ID_LIMIT: usize = 1024;

/// What `parse_line` gave for one line, and its heap above the line.
struct Measure {
    name: &'static str,
    line: usize,
    peak: usize,
    kept: usize,
    parsed: Result<Incoming, ProtocolError>,
}

fn measure(name: &'static str, line: &str) -> Measure {
    let base = LIVE.load(Relaxed);
    PEAK.store(base, Relaxed);
    let parsed = parse_line(line);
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

/// `head`, `fill` many times, `tail`, and `end`: exactly `MAX_LINE_BYTES`
/// bytes.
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

const DELTA_HEAD: &str = r#"{"method":"item/agentMessage/delta","params":{"threadId":"t","turnId":"v","itemId":"m","delta":""#;
const DELTA_TAIL: &str = r#""}}"#;
const TOOL_HEAD: &str = r#"{"method":"item/started","params":{"threadId":"t","turnId":"v","item":{"type":"mcpToolCall","id":"c","server":"s","tool":"t","arguments":["#;
const TOOL_TAIL: &str = "]}}}";

/// A tool input `[body]`, with no pad.
fn tool_input(body: &str) -> String {
    format!("{TOOL_HEAD}{body}{TOOL_TAIL}")
}

/// A tool input `[body]`, and a member that no reader uses, which pads the
/// line to the maximum size.
fn tool_input_unused_pad(body: &str) -> String {
    padded(
        &format!(r#"{TOOL_HEAD}{body}]}},"unused":""#),
        "x",
        "",
        r#""}}"#,
    )
}

/// A tool input `[body, "xxx..."]` padded to the maximum size, with an
/// escape at the end of the pad when `escape` is set.
fn tool_input_padded(body: &str, escape: bool) -> String {
    padded(
        &format!("{TOOL_HEAD}{body},\""),
        "x",
        if escape { "\\n" } else { "" },
        &format!("\"{TOOL_TAIL}"),
    )
}

/// One hostile line and the bounds of its heap above the line, in MiB: the
/// peak while `parse_line` runs and the bytes that its result keeps. The line
/// is made only when the shape is measured.
struct Shape {
    name: &'static str,
    line: Box<dyn Fn() -> String>,
    peak_mib: f64,
    kept_mib: f64,
}

fn shape(
    name: &'static str,
    line: impl Fn() -> String + 'static,
    peak_mib: f64,
    kept_mib: f64,
) -> Shape {
    Shape {
        name,
        line: Box::new(line),
        peak_mib,
        kept_mib,
    }
}

fn shapes() -> Vec<Shape> {
    let zeros = |count: usize| vec!["0"; count].join(",");
    vec![
        // Texts. The text of a delta is the reply: it is kept whole.
        shape(
            "delta text",
            || padded(DELTA_HEAD, "x", "", DELTA_TAIL),
            64.1,
            64.1,
        ),
        shape(
            "delta text, one escape",
            || padded(DELTA_HEAD, "x", "\\n", DELTA_TAIL),
            192.1,
            64.1,
        ),
        shape(
            "delta text, escapes",
            || padded(DELTA_HEAD, "xxxxxxx\\n", "", DELTA_TAIL),
            121.0,
            57.0,
        ),
        shape(
            "delta of escaped quotes",
            || padded(DELTA_HEAD, "\\\"", "", DELTA_TAIL),
            64.1,
            32.1,
        ),
        // Tool inputs: kept whole up to their budget of 2 MiB, then cut. An
        // item after the cut is skipped with no decode.
        shape(
            "tool input, nested objects",
            || tool_input(&nested(100, 648)),
            2.0,
            2.0,
        ),
        shape(
            "tool input, nested objects, unused pad",
            || tool_input_unused_pad(&nested(100, 648)),
            2.0,
            2.0,
        ),
        shape(
            "tool input, nested objects, pad",
            || tool_input_padded(&nested(100, 648), false),
            2.0,
            2.0,
        ),
        shape(
            "tool input, nested objects, pad, escape",
            || tool_input_padded(&nested(100, 648), true),
            2.0,
            2.0,
        ),
        shape(
            "tool input, many scalars",
            move || tool_input(&zeros(2_000_000)),
            2.0,
            1.5,
        ),
        shape(
            "tool input, many scalars, unused pad",
            move || tool_input_unused_pad(&zeros(2_000_000)),
            2.0,
            1.5,
        ),
        shape(
            "tool input, many strings",
            || tool_input(&vec![r#""ab""#; 1_000_000].join(",")),
            2.0,
            1.5,
        ),
        shape(
            "tool input, many escaped strings",
            || tool_input(&vec![r#""a\nb\"c""#; 1_000_000].join(",")),
            2.0,
            1.5,
        ),
        shape(
            "tool input, nested lists",
            || {
                let lists = format!("{}0{}", "[".repeat(120), "]".repeat(120));
                tool_input(&vec![lists.as_str(); 4000].join(","))
            },
            2.5,
            2.5,
        ),
        shape(
            "tool input, many keys",
            || {
                tool_input(&format!(
                    "{{{}}}",
                    (0..400_000)
                        .map(|i| format!(r#""k{i}":1"#))
                        .collect::<Vec<_>>()
                        .join(",")
                ))
            },
            2.0,
            2.0,
        ),
        shape(
            "tool input, key of 32 MiB",
            || tool_input(&format!(r#"{{"{}":1}}"#, "k".repeat(32 * MIB))),
            0.1,
            0.1,
        ),
        shape(
            "tool input, text of 64 MiB",
            || {
                padded(
                    &format!("{TOOL_HEAD}\""),
                    "x",
                    "",
                    &format!("\"{TOOL_TAIL}"),
                )
            },
            2.5,
            2.5,
        ),
        shape(
            "tool input, text of 64 MiB, one escape",
            || {
                padded(
                    &format!("{TOOL_HEAD}\""),
                    "x",
                    "\\n",
                    &format!("\"{TOOL_TAIL}"),
                )
            },
            192.5,
            2.5,
        ),
        // Values of the schema: at most 8 MiB, else the line is refused.
        shape(
            "model list, many entries",
            || {
                let entry = r#"{"model":"m","displayName":"M","isDefault":false,"hidden":false,"supportedReasoningEfforts":[{"reasoningEffort":"low"}]}"#;
                format!(
                    r#"{{"id":1,"result":{{"data":[{}]}}}}"#,
                    vec![entry; 100_000].join(",")
                )
            },
            5.5,
            0.1,
        ),
        shape(
            "model list, empty objects",
            || {
                format!(
                    r#"{{"id":1,"result":{{"data":[{}]}}}}"#,
                    vec![r#"{"model":{},"displayName":{},"name":{}}"#; 100_000].join(",")
                )
            },
            2.3,
            0.1,
        ),
        shape(
            "model list, numbers, unused pad",
            move || {
                padded(
                    &format!(
                        r#"{{"id":1,"result":{{"data":[{}],"unused":""#,
                        zeros(2_000_000)
                    ),
                    "x",
                    "",
                    r#""}}"#,
                )
            },
            6.5,
            0.1,
        ),
        shape(
            "tool result, many text blocks",
            || {
                format!(
                    r#"{{"method":"item/completed","params":{{"turnId":"v","item":{{"type":"mcpToolCall","id":"c","result":{{"content":[{}]}}}}}}}}"#,
                    vec![r#"{"type":"text","text":"a"}"#; 1_000_000].join(",")
                )
            },
            7.2,
            0.1,
        ),
        shape(
            "config/read, 100 000 servers",
            || {
                let servers: Vec<String> = (0..100_000)
                    .map(|i| format!(r#""server-{i}":{{"command":"run"}}"#))
                    .collect();
                format!(
                    r#"{{"id":2,"result":{{"config":{{"mcp_servers":{{{}}}}}}}}}"#,
                    servers.join(",")
                )
            },
            7.5,
            0.1,
        ),
        // Mixed shapes (review of PR #158): each list growth holds its old
        // block and its new block at the same time, and the count includes
        // both.
        shape(
            "config/read, 32 000 names, then 131 072 numbers",
            move || {
                let servers: Vec<String> = (0..32_000).map(|i| format!(r#""s{i}":0"#)).collect();
                format!(
                    r#"{{"id":2,"result":{{"config":{{"mcp_servers":{{{}}}}},"data":[{}]}}}}"#,
                    servers.join(","),
                    zeros(131_072)
                )
            },
            6.5,
            0.1,
        ),
        shape(
            "tool input of 3 MiB, 5 000 blocks, then 131 072 numbers",
            move || {
                format!(
                    r#"{{"method":"item/completed","params":{{"turnId":"v","item":{{"type":"mcpToolCall","id":"c","arguments":"{}","result":{{"content":[{}],"content":[{}]}}}}}}}}"#,
                    "x".repeat(3 * MIB),
                    vec![r#"{"type":"text","text":"a"}"#; 5000].join(","),
                    zeros(131_072)
                )
            },
            8.5,
            0.1,
        ),
        // IDs over the limit are refused. Only an escape makes `serde_json`
        // decode the ID before the refusal.
        shape(
            "turn ID of 64 MiB",
            || {
                padded(
                    r#"{"method":"turn/started","params":{"turn":{"id":""#,
                    "v",
                    "",
                    r#""}}}"#,
                )
            },
            0.1,
            0.1,
        ),
        shape(
            "turn ID of 64 MiB, one escape",
            || {
                padded(
                    r#"{"method":"turn/started","params":{"turn":{"id":""#,
                    "v",
                    "\\n",
                    r#""}}}"#,
                )
            },
            192.1,
            0.1,
        ),
        shape(
            "4 000 turn IDs over the limit",
            || {
                let id = "v".repeat(ID_LIMIT + 1);
                format!(
                    r#"{{"method":"turn/started","params":{{"turn":{{"id":"{id}"}},"thread":{{"id":"{id}"}},"turnId":"{id}","items":[{}]}}}}"#,
                    vec![format!(r#"{{"id":"{id}"}}"#); 4000].join(",")
                )
            },
            0.1,
            0.1,
        ),
        // Members that no reader uses cost nothing.
        shape(
            "unused member, nested objects, pad",
            || {
                padded(
                    &format!(
                        r#"{{"method":"turn/started","params":{{"turn":{{"id":"v"}},"other":[{},""#,
                        nested(100, 648)
                    ),
                    "x",
                    "",
                    r#""]}}"#,
                )
            },
            0.1,
            0.1,
        ),
        shape(
            "unused member, escaped strings, pad",
            || {
                padded(
                    r#"{"method":"x","params":{"other":[""#,
                    "\\n\\\"\",\"",
                    "",
                    r#""]}}"#,
                )
            },
            0.1,
            0.1,
        ),
        shape(
            "unused key of 64 MiB",
            || padded(r#"{"method":"x","params":{""#, "k", "", r#"":1}}"#),
            0.1,
            0.1,
        ),
        shape(
            "unused keys with escapes",
            || {
                format!(
                    r#"{{"method":"x","params":{{{}}}}}"#,
                    (0..1_000_000)
                        .map(|i| format!(r#""k\n{i}":0"#))
                        .collect::<Vec<_>>()
                        .join(",")
                )
            },
            0.1,
            0.1,
        ),
        shape(
            "thread/resume result, long history",
            || {
                let turn = r#"{"id":"turn","items":[{"type":"userMessage","content":[{"type":"text","text":"hello"}]},{"type":"agentMessage","text":"reply"}],"status":"completed"}"#;
                format!(
                    r#"{{"id":3,"result":{{"thread":{{"id":"t","turns":[{}]}},"modelProvider":"openai"}}}}"#,
                    vec![turn; 200_000].join(",")
                )
            },
            0.1,
            0.1,
        ),
        // Lines of a real size that the driver must read.
        shape(
            "config/read, 20 000 servers",
            || {
                let servers: Vec<String> = (0..20_000)
                    .map(|i| {
                        format!(r#""server-{i}":{{"command":"run","env":{{"TOKEN":"secret"}}}}"#)
                    })
                    .collect();
                format!(
                    r#"{{"id":2,"result":{{"config":{{"mcp_servers":{{{}}}}}}}}}"#,
                    servers.join(",")
                )
            },
            2.5,
            2.5,
        ),
        shape(
            "file change, 1 000 changes",
            || {
                let changes: Vec<String> = (0..1000)
                    .map(|i| {
                        format!(
                            r#"{{"path":"/w/src/file{i}.rs","kind":{{"type":"update","move_path":null}},"diff":"@@ -1 +1 @@\n-a\n+b\n"}}"#
                        )
                    })
                    .collect();
                format!(
                    r#"{{"method":"item/started","params":{{"threadId":"t","turnId":"v","item":{{"type":"fileChange","id":"f","status":"inProgress","changes":[{}]}}}}}}"#,
                    changes.join(",")
                )
            },
            1.6,
            1.6,
        ),
    ]
}

fn is_over_budget(parsed: &Result<Incoming, ProtocolError>) -> bool {
    matches!(parsed, Err(error) if format!("{error:?}").starts_with("OverBudget"))
}

/// The line gives a tool call whose input holds the cut mark of the driver.
fn is_cut(parsed: &Result<Incoming, ProtocolError>) -> bool {
    matches!(parsed, Ok(Incoming::Notification { params, .. })
        if params["item"]["arguments"].to_string().contains(CUT_MARK))
}

fn is_long_id(parsed: &Result<Incoming, ProtocolError>) -> bool {
    matches!(parsed, Err(error) if format!("{error:?}").starts_with("LongId"))
}

fn outcome(parsed: &Result<Incoming, ProtocolError>) -> String {
    match parsed {
        Ok(Incoming::Response { .. }) => "response".into(),
        Ok(Incoming::Notification { .. }) => "notification".into(),
        Ok(Incoming::ServerRequest { .. }) => "request".into(),
        Err(error) => format!("{error}"),
    }
}

#[test]
fn the_memory_of_one_line_has_its_bound() {
    let mut failures = Vec::new();
    let mut results = Vec::new();
    for shape in shapes() {
        let line = (shape.line)();
        let result = measure(shape.name, &line);
        drop(line);
        let peak = result.peak as f64 / MIB as f64;
        let kept = result.kept as f64 / MIB as f64;
        println!(
            "{:<40} line {:>6.2} MiB, peak {:>8.3} MiB (bound {:>5.1}), kept {:>7.3} MiB (bound {:>5.1}), {}",
            result.name,
            result.line as f64 / MIB as f64,
            peak,
            shape.peak_mib,
            kept,
            shape.kept_mib,
            outcome(&result.parsed),
        );
        if peak > shape.peak_mib {
            failures.push(format!("{}: peak {peak:.3} MiB", result.name));
        }
        if kept > shape.kept_mib {
            failures.push(format!("{}: kept {kept:.3} MiB", result.name));
        }
        results.push(result);
    }
    let find = |name: &str| {
        &results
            .iter()
            .find(|result| result.name == name)
            .unwrap()
            .parsed
    };
    // The refusals and the cuts.
    for name in [
        "model list, many entries",
        "model list, empty objects",
        "model list, numbers, unused pad",
        "tool result, many text blocks",
        "config/read, 100 000 servers",
        "config/read, 32 000 names, then 131 072 numbers",
        "tool input of 3 MiB, 5 000 blocks, then 131 072 numbers",
    ] {
        if !is_over_budget(find(name)) {
            failures.push(format!("{name}: not over the budget"));
        }
    }
    for name in [
        "tool input, nested objects",
        "tool input, nested objects, unused pad",
        "tool input, nested objects, pad",
        "tool input, nested objects, pad, escape",
        "tool input, many scalars",
        "tool input, many scalars, unused pad",
        "tool input, many strings",
        "tool input, many escaped strings",
        "tool input, nested lists",
        "tool input, many keys",
        "tool input, key of 32 MiB",
        "tool input, text of 64 MiB",
        "tool input, text of 64 MiB, one escape",
    ] {
        if !is_cut(find(name)) {
            failures.push(format!("{name}: the tool input is not cut"));
        }
    }
    for name in [
        "turn ID of 64 MiB",
        "turn ID of 64 MiB, one escape",
        "4 000 turn IDs over the limit",
    ] {
        if !is_long_id(find(name)) {
            failures.push(format!("{name}: the long ID is not refused"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");

    // The lines that the driver must still read.
    let Ok(Incoming::Notification { params, .. }) = find("delta text") else {
        panic!("the delta is not read");
    };
    assert!(params["delta"].as_str().unwrap().len() > MAX_LINE_BYTES - 200);
    let Ok(Incoming::Notification { params, .. }) = find("file change, 1 000 changes") else {
        panic!("the file change is not read");
    };
    assert_eq!(params["item"]["changes"].as_array().unwrap().len(), 1000);
    let Ok(Incoming::Response {
        result: Ok(result), ..
    }) = find("config/read, 20 000 servers")
    else {
        panic!("the config/read result is not read");
    };
    assert_eq!(server_names_from_config_read(result).unwrap().len(), 20_000);
    let Ok(Incoming::Response {
        result: Ok(result), ..
    }) = find("thread/resume result, long history")
    else {
        panic!("the thread/resume result is not read");
    };
    assert_eq!(result["thread"]["id"], "t");
    assert!(matches!(
        find("unused member, nested objects, pad"),
        Ok(Incoming::Notification { .. })
    ));
}
