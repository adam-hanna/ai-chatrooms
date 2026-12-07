//! The memory charges of the Codex driver (#67, review round 2 of PR #128).
//!
//! The queue budget of a member and the cut of a tool input count memory with
//! `server::value_memory` and `server::event_memory`. A count that is lower
//! than the real heap makes the budget too weak: the review found a shape
//! whose real memory was 39 times the old estimate. A counting global
//! allocator measures the real heap of hostile shapes, and the test asserts:
//!
//! - the charge of a value is not less than its real heap;
//! - the charge is not more than 4 times the real heap, plus a small
//!   constant, so the budget is not wasted;
//! - a value that `bound_value` cut to 1 MiB holds at most 1 MiB of heap;
//! - the charge of a `ToolCall` event is not less than its real heap.
//!
//! This file is its own crate. Its allocator needs `unsafe`, which the crate
//! lint denies in `src/`. `tests/architecture.rs` reads only `src/`. The
//! Claude parser follow-up (PR #124) uses the same pattern in
//! `tests/claude_line_memory.rs`. The file has one test, so that no other
//! test allocates at the same time.
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use ai_chatrooms::drivers::DriverEvent;
use ai_chatrooms::drivers::codex::server::{
    CUT_MARK, MAX_TOOL_INPUT_BYTES, VALUE_COST, bound_event, bound_value, event_memory,
    value_memory,
};
use serde_json::Value;

/// Counts the live heap bytes.
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);

// SAFETY: each method forwards to `System` with the same arguments, and only
// adds counters.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller keeps the contract of `GlobalAlloc::alloc`.
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            LIVE.fetch_add(layout.size(), Relaxed);
        }
        pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller keeps the contract of `GlobalAlloc::alloc_zeroed`.
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if !pointer.is_null() {
            LIVE.fetch_add(layout.size(), Relaxed);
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
                LIVE.fetch_add(new_size - old, Relaxed);
            } else {
                LIVE.fetch_sub(old - new_size, Relaxed);
            }
        }
        moved
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Bytes that other code (the test harness) can allocate at the same time.
const NOISE: usize = 16 * 1024;

/// Runs `make` and returns its result and the heap that the result keeps.
fn kept<T>(make: impl FnOnce() -> T) -> (T, usize) {
    let before = LIVE.load(Relaxed);
    let value = make();
    let after = LIVE.load(Relaxed);
    (value, after.saturating_sub(before))
}

/// Hostile shapes of a tool input, as JSON text.
fn shapes() -> Vec<(&'static str, String)> {
    let join = |item: &str, count: usize| {
        let mut text = String::from("[");
        for index in 0..count {
            if index > 0 {
                text.push(',');
            }
            text.push_str(item);
        }
        text.push(']');
        text
    };
    let mut wide = String::from("{");
    for index in 0..20_000 {
        if index > 0 {
            wide.push(',');
        }
        wide.push_str(&format!("\"key-{index}\":{index}"));
    }
    wide.push('}');
    // 120 levels: the codec parses at most 128.
    let mut deep = String::new();
    for _ in 0..60 {
        deep.push_str("{\"a\":[");
    }
    deep.push('1');
    for _ in 0..60 {
        deep.push_str("]}");
    }
    vec![
        ("objects with one key", join("{\"a\":1}", 60_000)),
        ("numbers", join("1", 200_000)),
        ("short strings", join("\"s\"", 100_000)),
        ("empty lists", join("[]", 100_000)),
        ("nested lists", join("[[1],[2]]", 30_000)),
        ("one wide object", wide),
        (
            "objects with one long key",
            join(&format!("{{\"{}\":1}}", "k".repeat(1024)), 2000),
        ),
        ("deep objects", deep),
        (
            "one long string",
            format!("\"{}\"", "x".repeat(4 * 1024 * 1024)),
        ),
    ]
}

#[test]
fn the_memory_charges_are_not_less_than_the_real_heap() {
    for (name, text) in shapes() {
        // As the codec parses a line.
        let (parsed, real) = kept(|| serde_json::from_str::<Value>(&text).unwrap());
        let charged = value_memory(&parsed) - VALUE_COST;
        assert!(
            real <= charged + NOISE,
            "{name}: real {real} > charged {charged}"
        );
        assert!(
            charged <= 4 * real + 4096,
            "{name}: charged {charged} is far above the real {real}"
        );

        // As the parser clones the arguments of an MCP tool call.
        let (clone, real) = kept(|| parsed.clone());
        let charged = value_memory(&clone) - VALUE_COST;
        assert!(
            real <= charged + NOISE,
            "{name} (clone): real {real} > charged {charged}"
        );
        drop(parsed);

        // The cut at the driver boundary.
        let before = LIVE.load(Relaxed);
        let clone_heap = real;
        let event = bound_event(DriverEvent::ToolCall {
            id: "call-1".into(),
            name: "mcp__room__send".into(),
            input: clone,
        });
        let event_heap = (LIVE.load(Relaxed) + clone_heap).saturating_sub(before);
        let DriverEvent::ToolCall { input, .. } = &event else {
            panic!("{name}: not a tool call");
        };
        let input_charge = value_memory(input);
        assert!(
            input_charge <= MAX_TOOL_INPUT_BYTES,
            "{name}: the cut input is charged {input_charge}"
        );
        assert!(
            event_heap <= MAX_TOOL_INPUT_BYTES + NOISE,
            "{name}: the cut event keeps {event_heap} bytes"
        );
        assert!(
            event_heap <= event_memory(&event) + NOISE,
            "{name}: the event keeps {event_heap}, charged {}",
            event_memory(&event)
        );
        if real > MAX_TOOL_INPUT_BYTES {
            assert!(input.to_string().contains(CUT_MARK), "{name}: no cut mark");
        }
        drop(event);

        // A value under the limit is not changed.
        let small: Value = serde_json::from_str(r#"{"to":["a"],"body":"b"}"#).unwrap();
        assert_eq!(bound_value(small.clone(), MAX_TOOL_INPUT_BYTES), small);
    }
}
