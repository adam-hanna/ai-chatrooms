//! Room export as Markdown or JSON (`docs/design-m4.md`, section 8; PRD
//! 11.8, 12; decision 5). M5 (`docs/design-m5.md`, section 12.1, decision
//! P19): [`FORMAT_VERSION`] 2.
//!
//! The export holds the timeline of a room **and the full transcripts** of
//! its agents. A transcript holds tool inputs and outputs, for example the
//! content of files and the output of commands, so it can hold secrets
//! ([`EXPORT_WARNING`]).
//!
//! The export is the view of the human. It holds the prompt of each agent,
//! each message with its routing state, and each gate decision with its
//! decider, its action, its targets, its reason and the `seq` of its
//! decision notice. It thus also holds messages and reasons that some agents
//! could not read: a message that the moderator refused, and a decision
//! notice that only its addressee, the moderator and the human read. The
//! rows of an earlier version (M2 to M4 decisions, a room with no moderator)
//! are written as they are stored.
//!
//! What never goes into an export: a member token or its hash, an
//! environment value, a session ID (the row ID and the vendor ID), the
//! `status_json` of a member, and the `input_json` of an `approvals` row.
//! The store reads give some of these fields (`Member::adopt_session`,
//! `TurnRow::session`); the writers copy only the fields of section 8.1, and
//! each transcript row only the payload fields of its kind ([`Item`]).
//!
//! The write (section 8.1): a new file with mode 0600 and a short random
//! name ([`TEMP_PREFIX`]) in the folder of the target, filled page by page
//! ([`Store::room_transcript_page`], [`PAGE_TURNS`] turns a page), then
//! renamed to the target. A failed write removes the temporary file, so no
//! partial file stays. The new file is made with `O_EXCL` and `O_NOFOLLOW`
//! (`process::platform::create_private_file`), and the rename replaces a
//! link at the target itself: no write goes through a symbolic link.
//!
//! This module knows no provider (`tests/architecture.rs`).

pub mod json;
pub mod markdown;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use tokio::io::AsyncWriteExt;

use crate::model::{
    ExportFormat, ExportReceipt, MemberId, MemberKind, RoomId, TurnEventKind, TurnId, UnixMillis,
};
use crate::process::platform;
use crate::store::{RoomExport, Store, StoreError, TurnEventRow, TurnExport};

/// The value of the field `format` of an export.
pub const FORMAT_NAME: &str = "aichatrooms.room-export";

/// The value of the field `version` of an export. Version 2 (M5) adds
/// `prompt` to each agent row, `noticeSeq` to each decision, and the counts
/// of turns to the room. The other fields of version 1 stay. #459, issue 5
/// adds the event kinds `plan` and `subagent_text` to version 2, and #490 adds
/// `thinking`. They change no field of an earlier kind. A reader skips each
/// event kind that it does not know.
pub const FORMAT_VERSION: u32 = 2;

/// The turns of one read of the transcripts (section 8.1). #490: 10, it was
/// 100. The export holds one page in memory, and a tool result can now have
/// 256 KiB in place of 16 KiB.
pub const PAGE_TURNS: u32 = 10;

/// The start of the name of the temporary file of an export
/// (`.aichatrooms-export.<16 hex digits>.part`, in the folder of the target).
pub const TEMP_PREFIX: &str = ".aichatrooms-export.";

/// The warning of section 8.2 (M5: `docs/design-m5.md`, section 12.1). The
/// Export control shows it before the save panel opens, the Markdown export
/// has it at the top, and the documentation site has the same text
/// (`site/guide/templates-export-delete.md`).
pub const EXPORT_WARNING: &str = "The export holds the full transcripts of the agents and the \
     prompt of each agent: file contents, command output, paths and branch names. It also holds \
     each message and the reason of each gate decision, also those that other agents could not \
     read: a message that waits or that was refused, and a decision notice. It can hold secrets, for example keys in a file that an agent read. Check it before \
     you share it.";

/// An error of an export.
#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    /// A read of the store failed, or the room does not exist.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The file could not be written. No partial file stays.
    #[error("the export file could not be written: {0}")]
    Io(#[from] std::io::Error),
    /// The save panel gave a path with no folder or no file name.
    #[error("the export path has no folder or no file name")]
    InvalidPath,
    /// The save panel failed.
    #[error("the save panel failed: {0}")]
    Panel(String),
    /// A page of turns did not move past the turn before it: the export
    /// stops instead of writing the same turns again.
    #[error("a page of the transcripts did not move past turn {0}")]
    NoProgress(TurnId),
}

/// The `after` of the next page of turns, or `None` when `page` is the last
/// page. A page that holds the `after` turn of its own read does not move
/// the position.
///
/// # Errors
///
/// Returns [`ExportError::NoProgress`] for such a page.
pub fn next_page(
    page: &[TurnExport],
    after: Option<&TurnId>,
) -> Result<Option<TurnId>, ExportError> {
    if let Some(after) = after
        && page.iter().any(|turn| turn.turn.id == *after)
    {
        return Err(ExportError::NoProgress(after.clone()));
    }
    match page.last() {
        Some(last) if page.len() >= PAGE_TURNS as usize => Ok(Some(last.turn.id.clone())),
        _ => Ok(None),
    }
}

/// The save panel of the core (section 6.5). The app uses the Rust side of
/// the dialog plugin (`commands/data.rs`). Tests use a stand-in.
#[async_trait]
pub trait SavePanel: Send + Sync {
    /// Asks the user for the path of the export, with `suggested` as the
    /// file name. `None`: the user cancelled.
    ///
    /// # Errors
    ///
    /// Returns [`ExportError::Panel`] when the panel failed.
    async fn choose(
        &self,
        suggested: &str,
        format: ExportFormat,
    ) -> Result<Option<PathBuf>, ExportError>;
}

/// The facts of the header of an export (section 8.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub app_version: String,
    pub exported_at: UnixMillis,
}

/// The extension of the file of a format, with no dot.
pub fn extension(format: ExportFormat) -> &'static str {
    match format {
        ExportFormat::Markdown => "md",
        ExportFormat::Json => "json",
    }
}

/// The file name that the save panel suggests: `<room slug>-<YYYY-MM-DD>.md`
/// or `.json` (section 8.2). The date is in UTC.
pub fn suggested_file_name(room_name: &str, format: ExportFormat, now: UnixMillis) -> String {
    let date = utc_time(now);
    let day = date.get(..10).unwrap_or(&date);
    format!("{}-{day}.{}", slug(room_name), extension(format))
}

/// The room name as a file name part: lowercase ASCII letters and digits,
/// each other run of characters as one `-`, at most 60 characters. `room`
/// when nothing is left.
pub fn slug(name: &str) -> String {
    let mut slug = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.len() >= 60 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "room".to_owned()
    } else {
        slug.to_owned()
    }
}

/// A time as ISO 8601 text in UTC, for example `2026-12-14T09:30:05Z`.
pub fn utc_time(millis: UnixMillis) -> String {
    let secs = millis.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    )
}

/// The date of a count of days since 1970-01-01 (the algorithm of Howard
/// Hinnant, "chrono-Compatible Low-Level Date Algorithms").
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// One transcript row as an export writes it: only the payload fields of
/// its kind (section 8.1). A field that the payload does not have is empty.
#[derive(Debug, Clone, PartialEq)]
pub enum Item<'a> {
    /// `parent`: #459, issue 5 (c), the ID of the tool call that started
    /// the subagent of this text, or `None` for a text of the agent.
    Text {
        text: &'a str,
        parent: Option<&'a str>,
    },
    ToolCall {
        name: &'a str,
        input: &'a serde_json::Value,
    },
    ToolResult {
        ok: Option<bool>,
        summary: &'a str,
    },
    Error {
        message: &'a str,
    },
    Permission {
        tool: &'a str,
        decision: &'a str,
        by: &'a str,
    },
    Steered {
        text: &'a str,
    },
    /// #490: the thinking summary that the vendor makes.
    Thinking {
        text: &'a str,
    },
    /// #459, issue 5 (b): the plan of the agent. Each step is its text and
    /// its status.
    Plan {
        explanation: Option<&'a str>,
        steps: Vec<PlanItem<'a>>,
    },
}

/// One step of an [`Item::Plan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanItem<'a> {
    pub step: &'a str,
    pub status: &'a str,
}

/// The JSON `null`, for a tool call with no input.
static NULL: serde_json::Value = serde_json::Value::Null;

impl<'a> Item<'a> {
    /// The export form of a `turn_events` row.
    pub fn from_row(row: &'a TurnEventRow) -> Self {
        let text = |key: &str| {
            row.payload
                .get(key)
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
        };
        match row.kind {
            TurnEventKind::Text => Self::Text {
                text: text("text"),
                parent: row
                    .payload
                    .get("parent")
                    .and_then(serde_json::Value::as_str),
            },
            TurnEventKind::ToolCall => Self::ToolCall {
                name: text("name"),
                input: row.payload.get("input").unwrap_or(&NULL),
            },
            TurnEventKind::ToolResult => Self::ToolResult {
                ok: row.payload.get("ok").and_then(serde_json::Value::as_bool),
                summary: text("summary"),
            },
            TurnEventKind::Error => Self::Error {
                message: text("message"),
            },
            TurnEventKind::Permission => Self::Permission {
                tool: text("tool"),
                decision: text("decision"),
                by: text("by"),
            },
            TurnEventKind::Steered => Self::Steered { text: text("text") },
            TurnEventKind::Thinking => Self::Thinking { text: text("text") },
            TurnEventKind::Plan => Self::Plan {
                explanation: row
                    .payload
                    .get("explanation")
                    .and_then(serde_json::Value::as_str),
                steps: row
                    .payload
                    .get("steps")
                    .and_then(serde_json::Value::as_array)
                    .map(|steps| {
                        steps
                            .iter()
                            .map(|step| {
                                let field = |key: &str| {
                                    step.get(key)
                                        .and_then(serde_json::Value::as_str)
                                        .unwrap_or("")
                                };
                                PlanItem {
                                    step: field("step"),
                                    status: field("status"),
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            },
        }
    }
}

/// The names of the members of the export, by ID. An ID with no member (it
/// cannot occur: the export reads the members in the same transaction) is
/// written as the ID.
#[derive(Debug, Clone, Default)]
pub struct Names(HashMap<MemberId, String>);

impl Names {
    /// The names of the members of `export`.
    pub fn of(export: &RoomExport) -> Self {
        Self(
            export
                .members
                .iter()
                .map(|member| (member.id.clone(), member.name.clone()))
                .collect(),
        )
    }

    /// The name of a member.
    pub fn name<'a>(&'a self, id: &'a MemberId) -> &'a str {
        self.0.get(id).map_or(id.as_str(), String::as_str)
    }
}

/// The place of the next turn in the transcript part: the members with
/// turns, in join order (section 8.1). Each agent of the export gets its own
/// entry, also one with no turn.
#[derive(Debug, Clone, Default)]
pub(crate) struct Cursor {
    /// The agents (each member that is not the human), in join order.
    agents: Vec<(MemberId, String)>,
    /// The index of the agent whose turns come now.
    current: Option<usize>,
    /// The index of the next agent to open.
    next: usize,
    /// The turns of the current agent so far.
    turns: u32,
}

impl Cursor {
    pub(crate) fn new(export: &RoomExport) -> Self {
        Self {
            agents: export
                .members
                .iter()
                .filter(|member| member.kind != MemberKind::Human)
                .map(|member| (member.id.clone(), member.name.clone()))
                .collect(),
            ..Self::default()
        }
    }

    /// Places the next turn, of the member `member`. Returns the agents to
    /// open before it, in order (empty: the turn belongs to the current
    /// agent), or `None` for a member that is not an agent of the export (a
    /// member that joined after the read of the timeline): the writer skips
    /// that turn.
    pub(crate) fn place(&mut self, member: &MemberId) -> Option<Vec<usize>> {
        if let Some(current) = self.current
            && self.agents[current].0 == *member
        {
            self.turns = self.turns.saturating_add(1);
            return Some(Vec::new());
        }
        let found = self.agents[self.next..]
            .iter()
            .position(|(id, _)| id == member)?;
        let target = self.next + found;
        let opened = (self.next..=target).collect();
        self.current = Some(target);
        self.next = target + 1;
        self.turns = 1;
        Some(opened)
    }

    /// The agents that are not open yet, at the end of the transcripts.
    pub(crate) fn rest(&mut self) -> Vec<usize> {
        let rest: Vec<usize> = (self.next..self.agents.len()).collect();
        if let Some(last) = rest.last() {
            self.current = Some(*last);
            self.turns = 0;
        }
        self.next = self.agents.len();
        rest
    }

    /// The ID and the name of an agent.
    pub(crate) fn agent(&self, index: usize) -> (&MemberId, &str) {
        let (id, name) = &self.agents[index];
        (id, name)
    }

    /// The number of the current turn in the transcript of its agent, from 1.
    pub(crate) fn turn_number(&self) -> u32 {
        self.turns
    }
}

/// One output format: the parts of the file, as text, in order.
pub(crate) trait Writer: Send {
    /// The header and the timeline.
    fn head(&mut self, export: &RoomExport, header: &Header) -> String;
    /// One page of transcripts.
    fn page(&mut self, turns: &[TurnExport]) -> String;
    /// The end of the file.
    fn tail(&mut self) -> String;
}

fn writer(format: ExportFormat, export: &RoomExport) -> Box<dyn Writer> {
    match format {
        ExportFormat::Markdown => Box::new(markdown::MarkdownWriter::new(export)),
        ExportFormat::Json => Box::new(json::JsonWriter::new(export)),
    }
}

/// Renders the whole export to a string. For tests and small rooms only:
/// [`write_room`] never holds the whole file in memory.
///
/// # Errors
///
/// Returns an [`ExportError`] when a read fails.
pub async fn render_room(
    store: &Store,
    room: &RoomId,
    format: ExportFormat,
    header: &Header,
) -> Result<String, ExportError> {
    let export = store.room_export(room).await?;
    let mut out = String::new();
    let mut writer = writer(format, &export);
    out.push_str(&writer.head(&export, header));
    let mut after = None;
    loop {
        let page = store
            .room_transcript_page(room, after.as_ref(), PAGE_TURNS)
            .await?;
        out.push_str(&writer.page(&page));
        match next_page(&page, after.as_ref())? {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    out.push_str(&writer.tail());
    Ok(out)
}

/// Writes the export of `room` to `path` (section 8.1): a temporary file in
/// the same folder (mode 0600), page by page, then a rename. A failed write
/// leaves no partial file. The room is read before the file is made, so an
/// unknown room makes no file.
///
/// # Errors
///
/// Returns an [`ExportError`]. Then neither the temporary file nor a new file
/// at `path` exists.
pub async fn write_room(
    store: &Store,
    room: &RoomId,
    format: ExportFormat,
    path: &Path,
    header: &Header,
) -> Result<ExportReceipt, ExportError> {
    match (path.parent(), path.file_name()) {
        (Some(folder), Some(_)) if !folder.as_os_str().is_empty() => {}
        _ => return Err(ExportError::InvalidPath),
    }
    let export = store.room_export(room).await?;
    let (target, mut file) = PrivateTarget::create(path, TEMP_PREFIX)?;
    match fill(
        &mut file,
        store,
        room,
        writer(format, &export),
        &export,
        header,
    )
    .await
    {
        Ok(bytes) => {
            target.commit(file).await?;
            Ok(ExportReceipt {
                path: path.to_string_lossy().into_owned(),
                bytes,
            })
        }
        Err(error) => {
            target.discard(file).await;
            Err(error)
        }
    }
}

/// A new private file next to a target (section 8.1): a short fixed name
/// with a random part, made with mode 0600 and no follow of a link
/// (`platform::create_private_file`). [`PrivateTarget::commit`] renames it
/// onto the target. A drop before the commit (for example of a cancelled
/// command future) removes it, so no partial file stays. The template
/// files (`template_file::write_path`) use it too.
pub struct PrivateTarget {
    temp: Option<PathBuf>,
    target: PathBuf,
}

impl PrivateTarget {
    /// Makes the temporary file `<prefix><16 hex digits>.part` in the folder
    /// of `target`, with one `open` and no wait, so that the guard exists
    /// before the next `.await`.
    ///
    /// # Errors
    ///
    /// The error of the random source or of the `open`, and
    /// `InvalidInput` for a path with no folder or no file name.
    pub fn create(target: &Path, prefix: &str) -> std::io::Result<(Self, tokio::fs::File)> {
        let folder = match (target.parent(), target.file_name()) {
            (Some(folder), Some(_)) if !folder.as_os_str().is_empty() => folder,
            _ => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "the path has no folder or no file name",
                ));
            }
        };
        let mut random = [0_u8; 8];
        getrandom::fill(&mut random).map_err(|error| std::io::Error::other(error.to_string()))?;
        let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        // A short fixed name, so that a long target name still fits.
        let temp = folder.join(format!("{prefix}{suffix}.part"));
        let file = platform::create_private_file(&temp)?;
        Ok((
            Self {
                temp: Some(temp),
                target: target.to_path_buf(),
            },
            tokio::fs::File::from_std(file),
        ))
    }

    /// Closes `file` and renames the temporary file onto the target. A failed
    /// rename removes the temporary file.
    ///
    /// # Errors
    ///
    /// The error of the rename.
    pub async fn commit(mut self, file: tokio::fs::File) -> std::io::Result<()> {
        drop(file);
        let Some(temp) = self.temp.take() else {
            return Ok(());
        };
        match tokio::fs::rename(&temp, &self.target).await {
            Ok(()) => Ok(()),
            Err(error) => {
                remove_temp(&temp).await;
                Err(error)
            }
        }
    }

    /// Closes `file` and removes the temporary file.
    pub async fn discard(mut self, file: tokio::fs::File) {
        drop(file);
        if let Some(temp) = self.temp.take() {
            remove_temp(&temp).await;
        }
    }
}

impl Drop for PrivateTarget {
    fn drop(&mut self) {
        if let Some(path) = self.temp.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Removes the temporary file of a failed write. A file that stays gets a
/// warning with no path.
async fn remove_temp(temp: &Path) {
    if let Err(remove) = tokio::fs::remove_file(temp).await
        && remove.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(error = %remove, "the temporary file of a failed export stays");
    }
}

/// Writes each part of the export to `file`, then flushes and syncs it.
/// Returns the count of bytes.
async fn fill(
    file: &mut tokio::fs::File,
    store: &Store,
    room: &RoomId,
    mut writer: Box<dyn Writer>,
    export: &RoomExport,
    header: &Header,
) -> Result<u64, ExportError> {
    let mut bytes = 0_u64;
    put(file, &writer.head(export, header), &mut bytes).await?;
    let mut after = None;
    loop {
        let page = store
            .room_transcript_page(room, after.as_ref(), PAGE_TURNS)
            .await?;
        put(file, &writer.page(&page), &mut bytes).await?;
        match next_page(&page, after.as_ref())? {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    put(file, &writer.tail(), &mut bytes).await?;
    file.flush().await?;
    file.sync_all().await?;
    Ok(bytes)
}

/// Writes `text` to `file` and adds its length to `bytes`.
async fn put(file: &mut tokio::fs::File, text: &str, bytes: &mut u64) -> std::io::Result<()> {
    file.write_all(text.as_bytes()).await?;
    *bytes = bytes.saturating_add(text.len() as u64);
    Ok(())
}

#[cfg(test)]
mod tests;
