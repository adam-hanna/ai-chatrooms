//! The Markdown form of an export (`docs/design-m4.md`, section 8.1).
//!
//! - A heading with the room name, the warning of section 8.2, the room
//!   facts and the brief, then a member table.
//! - M5 (`docs/design-m5.md`, section 12.1): `## Prompts`, with the prompt of
//!   each agent in a fenced block.
//! - The timeline: each message as `### #41 "impl" to "reviewer" (task)`
//!   with its routing state and its body in a fenced block, and each routing
//!   decision and room event as one italic line at its seq. A decision comes
//!   right after its message. A gate decision of M5 names its decider, its
//!   action, its targets, its reason and the number of its decision notice,
//!   so that a reader can follow a refused or redirected message with no
//!   app. A state in which a message waits or got no delivery has its meaning
//!   in words (`docs/design-m5.md`, section 4.2).
//! - `## Transcripts`: one `### "impl"` for each agent, one
//!   `#### Turn 3 (delivery, completed, <time>)` for each turn, the input in
//!   a fenced block, a tool call as one line with the tool name and its
//!   input in a fenced `json` block, a tool result as one line with its
//!   summary, a text in a fenced block.
//!
//! Each fence is one backtick longer than the longest backtick run of its
//! text, and at least three. Each text that a person or an agent chose and
//! that is not in a fenced block is a quoted string (PRD 7.4), with the
//! Markdown characters escaped, so that it stays one line and makes no
//! Markdown of its own.

use std::fmt::Write as _;

use super::{Cursor, EXPORT_WARNING, FORMAT_NAME, FORMAT_VERSION, Header, Item, Names, Writer};
use crate::model::{
    ControlKind, DecisionAction, Member, MemberId, MemberKind, Message, MessageKind, RoomEvent,
    RoomEventKind, RoutingDecision, RoutingState, Seq,
};
use crate::store::{RoomExport, TurnExport};
use crate::supervisor::turn_input::quote;

/// The Markdown writer. It keeps the place in the transcripts between
/// pages.
pub(crate) struct MarkdownWriter {
    names: Names,
    cursor: Cursor,
    /// The current agent has a turn in the file.
    has_turn: bool,
    /// An agent is open.
    open: bool,
}

impl MarkdownWriter {
    pub(crate) fn new(export: &RoomExport) -> Self {
        Self {
            names: Names::of(export),
            cursor: Cursor::new(export),
            has_turn: false,
            open: false,
        }
    }

    fn open_agents(&mut self, out: &mut String, agents: &[usize]) {
        for index in agents {
            self.close_agent(out);
            let (_, name) = self.cursor.agent(*index);
            let _ = write!(out, "### {}\n\n", inline(&quote(name)));
            self.open = true;
        }
    }

    fn close_agent(&mut self, out: &mut String) {
        if self.open && !self.has_turn {
            out.push_str("*No turns.*\n\n");
        }
        self.open = false;
        self.has_turn = false;
    }

    fn name(&self, id: &MemberId) -> String {
        inline(&quote(self.names.name(id)))
    }

    fn names(&self, ids: &[MemberId]) -> String {
        ids.iter()
            .map(|id| self.name(id))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn message(&self, out: &mut String, message: &Message) {
        let _ = write!(out, "### #{} {}", message.seq, self.name(&message.from));
        if !message.to.is_empty() {
            let _ = write!(out, " to {}", self.names(&message.to));
        }
        let _ = write!(out, " ({})\n\n", message.kind.as_str());
        let mut facts = vec![super::utc_time(message.created_at)];
        match message.reply_to {
            Some(reply_to) if message.kind == MessageKind::Decision => {
                facts.push(format!("decision notice on #{reply_to}"));
            }
            Some(reply_to) => facts.push(format!("reply to #{reply_to}")),
            None => {}
        }
        facts.push(format!("depth {}", message.depth));
        if message.urgent {
            facts.push("urgent".to_owned());
        }
        facts.push(routing(message.routing_state));
        let _ = write!(out, "*{}*\n\n", facts.join(", "));
        out.push_str(&fenced(&message.body, ""));
        out.push('\n');
    }

    /// One decision line. A gate decision of M5 (`allow`, `redirect`,
    /// `refuse`) has its reason and its decision notice; a decision of M2 to
    /// M4 (`route`, `reply`, `dismiss`) keeps the form of M4, with its note.
    fn decision(&self, out: &mut String, decision: &RoutingDecision) {
        let gate = matches!(
            decision.action,
            DecisionAction::Allow | DecisionAction::Redirect | DecisionAction::Refuse
        );
        let mut line = format!(
            "#{} {} by {}: {}",
            decision.seq,
            if gate { "gate decision" } else { "decision" },
            self.name(&decision.decided_by),
            decision.action.as_str()
        );
        if !decision.to.is_empty() {
            let _ = write!(line, " to {}", self.names(&decision.to));
        }
        match (&decision.note, gate) {
            (Some(note), true) => {
                let _ = write!(line, ", reason {}", inline(&quote(note)));
            }
            (Some(note), false) => {
                let _ = write!(line, ", note {}", inline(&quote(note)));
            }
            (None, true) if decision.action != DecisionAction::Allow => {
                line.push_str(", no reason");
            }
            (None, _) => {}
        }
        if let Some(notice) = decision.notice_seq {
            let _ = write!(line, ", decision notice #{notice}");
        }
        let _ = write!(
            out,
            "*{line} ({})*\n\n",
            super::utc_time(decision.decided_at)
        );
    }

    fn event(&self, out: &mut String, event: &RoomEvent) {
        let value = serde_json::to_value(&event.kind).unwrap_or(serde_json::Value::Null);
        let mut line = format!("#{} room event: ", event.at_seq);
        let kind = value
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        line.push_str(&inline(kind));
        if let Some(fields) = value.as_object() {
            let parts: Vec<String> = fields
                .iter()
                .filter(|(key, _)| key.as_str() != "type")
                .map(|(key, value)| format!("{key} {}", self.field(key, value)))
                .collect();
            if !parts.is_empty() {
                let _ = write!(line, ", {}", parts.join(", "));
            }
        }
        if let Some(meaning) = self.meaning(&event.kind) {
            let _ = write!(line, ". {meaning}");
        }
        let _ = write!(out, "*{line} ({})*\n\n", super::utc_time(event.created_at));
    }

    /// The meaning of a room event of M5 in words, for a reader with no app
    /// (`docs/design-m5.md`, sections 8.1, 13.4 and 13.6), and of the control
    /// event of #459 (`docs/design-agent-view.md`, section 6.5). `None` for
    /// each other event: its type and its fields say enough.
    fn meaning(&self, kind: &RoomEventKind) -> Option<String> {
        match kind {
            RoomEventKind::GateNotice => Some(
                "From here on, each message of an agent to another agent waits for a gate \
                 decision. A message before this line was delivered with no gate decision."
                    .to_owned(),
            ),
            RoomEventKind::ModeratorSet {
                member,
                replaced: false,
            } => Some(format!("{} is the moderator now.", self.name(member))),
            RoomEventKind::ModeratorSet {
                member,
                replaced: true,
            } => Some(format!(
                "The moderator was replaced: {} runs in a new session, with the settings of the \
                 member table. The file keeps no earlier settings.",
                self.name(member)
            )),
            RoomEventKind::EarlierModeratorReplaced {
                member,
                worktree_path,
                ..
            } => {
                let mut text = format!(
                    "The app replaced the moderator of an earlier version: {} runs in a new \
                     session, with no worktree, on the preset ask.",
                    self.name(member)
                );
                if worktree_path.is_some() {
                    text.push_str(
                        " Its earlier worktree and branch stay on disk. The app does not delete \
                         them.",
                    );
                }
                Some(text)
            }
            RoomEventKind::ModeratorControl {
                member,
                by,
                action,
                keep,
            } => {
                // The words before and after the name of the agent
                // (`docs/design-agent-view.md`, section 6.7).
                let (before, after) = match action {
                    ControlKind::StopTurn => ("stop the turn of", ""),
                    ControlKind::Compact => ("compact the context of", ""),
                    ControlKind::Restart => ("restart", " with a handoff note"),
                };
                let mut text = format!(
                    "The moderator {} asked to {before} {}{after}.",
                    self.name(by),
                    self.name(member)
                );
                if *keep {
                    text.push_str(" The moderator gave a text to keep.");
                }
                Some(text)
            }
            // Issue #500 (`docs/design-m3.md`, section 19.2).
            RoomEventKind::FullAutoSwitched { on: true, .. } => Some(
                "The human turned on \"Full auto for every agent\": from here on, each agent \
                 that is not the moderator runs on full_auto, also an agent that joins later. \
                 The moderator stays on ask."
                    .to_owned(),
            ),
            RoomEventKind::FullAutoSwitched { on: false, .. } => Some(
                "The human turned off \"Full auto for every agent\": from here on, each agent \
                 runs on its own preset again (the column \"preset\" of the member table)."
                    .to_owned(),
            ),
            _ => None,
        }
    }

    /// A field of a room event: a member ID as the quoted name, a text as a
    /// quoted string, each other value as JSON.
    fn field(&self, key: &str, value: &serde_json::Value) -> String {
        let member = matches!(key, "member" | "by" | "members");
        match value {
            serde_json::Value::String(text) if member => self.name(&MemberId::from(text.as_str())),
            serde_json::Value::String(text) => inline(&quote(text)),
            serde_json::Value::Array(items) => {
                let items: Vec<String> = items.iter().map(|item| self.field(key, item)).collect();
                format!("[{}]", items.join(", "))
            }
            other => inline(&other.to_string()),
        }
    }

    fn turn(&mut self, out: &mut String, turn: &TurnExport) {
        let row = &turn.turn;
        let _ = write!(
            out,
            "#### Turn {} ({}, {}, {})\n\n",
            self.cursor.turn_number(),
            row.trigger.as_str(),
            row.state.as_str(),
            super::utc_time(row.started_at)
        );
        let mut facts = Vec::new();
        if let Some(ended) = row.ended_at {
            facts.push(format!("ended {}", super::utc_time(ended)));
        }
        if let Some(usage) = &row.usage {
            let mut tokens = format!("context {} tokens", usage.context_tokens);
            if let Some(window) = usage.context_window {
                let _ = write!(tokens, " of {window}");
            }
            let _ = write!(
                tokens,
                ", input {}, output {}",
                usage.input_tokens, usage.output_tokens
            );
            facts.push(tokens);
        }
        if !facts.is_empty() {
            let _ = write!(out, "*{}*\n\n", facts.join("; "));
        }
        out.push_str("Input:\n\n");
        out.push_str(&fenced(&row.input, ""));
        out.push('\n');
        for event in &turn.events {
            match Item::from_row(event) {
                Item::Text { text, parent } => {
                    match parent {
                        // #459, issue 5 (c).
                        Some(parent) => {
                            let _ = write!(
                                out,
                                "Text of the subagent of tool call {}:\n\n",
                                inline(&quote(parent))
                            );
                        }
                        None => out.push_str("Text:\n\n"),
                    }
                    out.push_str(&fenced(text, ""));
                }
                Item::ToolCall { name, input } => {
                    let _ = write!(out, "Tool call {}:\n\n", inline(&quote(name)));
                    let input =
                        serde_json::to_string_pretty(input).unwrap_or_else(|_| input.to_string());
                    out.push_str(&fenced(&input, "json"));
                }
                Item::ToolResult { ok, summary } => {
                    let state = match ok {
                        Some(true) => "ok",
                        Some(false) => "failed",
                        None => "unknown",
                    };
                    let _ = writeln!(out, "Tool result ({state}): {}", inline(&quote(summary)));
                }
                Item::Error { message } => {
                    let _ = writeln!(out, "Error: {}", inline(&quote(message)));
                }
                Item::Permission { tool, decision, by } => {
                    let _ = writeln!(
                        out,
                        "Permission for {}: {}, by {}",
                        inline(&quote(tool)),
                        inline(&quote(decision)),
                        inline(&quote(by))
                    );
                }
                Item::Steered { text } => {
                    out.push_str("Urgent message:\n\n");
                    out.push_str(&fenced(text, ""));
                }
                // #490.
                Item::Thinking { text } => {
                    out.push_str("Thinking (summary):\n\n");
                    out.push_str(&fenced(text, ""));
                }
                // #459, issue 5 (b).
                Item::Plan { explanation, steps } => {
                    out.push_str("Plan:\n\n");
                    if let Some(explanation) = explanation {
                        out.push_str(&fenced(explanation, ""));
                        out.push('\n');
                    }
                    for step in &steps {
                        let _ = writeln!(
                            out,
                            "- {}: {}",
                            inline(&quote(step.status)),
                            inline(&quote(step.step))
                        );
                    }
                }
            }
            out.push('\n');
        }
    }
}

impl Writer for MarkdownWriter {
    fn head(&mut self, export: &RoomExport, header: &Header) -> String {
        let mut out = String::new();
        let room = &export.room;
        let _ = write!(out, "# Room {}\n\n", inline(&quote(&room.name)));
        let _ = write!(
            out,
            "Exported from AI Chatrooms {} at {}. Format `{FORMAT_NAME}`, version {FORMAT_VERSION}.\n\n",
            inline(&header.app_version),
            super::utc_time(header.exported_at)
        );
        let _ = write!(out, "> **Warning.** {EXPORT_WARNING}\n\n");
        out.push_str("## Room\n\n");
        let _ = writeln!(out, "- State: {}", room.state.as_str());
        let _ = writeln!(
            out,
            "- Repository: {}",
            room.repo_path
                .as_deref()
                .map_or_else(|| "none".to_owned(), |path| inline(&quote(path)))
        );
        let _ = writeln!(
            out,
            "- Base branch: {}",
            room.base_branch
                .as_deref()
                .map_or_else(|| "HEAD".to_owned(), |branch| inline(&quote(branch)))
        );
        let _ = writeln!(out, "- Created: {}", super::utc_time(room.created_at));
        let moderator = export.members.iter().find(|member| {
            member.is_moderator && member.kind == MemberKind::Agent && member.removed_at.is_none()
        });
        match moderator {
            Some(member) => {
                let _ = writeln!(out, "- Moderator: {}", inline(&quote(&member.name)));
            }
            None => out.push_str(
                "- Moderator: none. From the gate notice in the timeline on (or from the start \
                 of the room when it has no gate notice), each message of an agent to another \
                 agent waits for the human.\n",
            ),
        }
        // Issue #500 (`docs/design-m3.md`, section 19.2).
        out.push_str(if room.full_auto {
            "- Full auto for every agent: on. Each agent that is not the moderator runs on \
             full_auto; the member table gives the own preset of each agent after it.\n"
        } else {
            "- Full auto for every agent: off\n"
        });
        let _ = writeln!(
            out,
            "- Turns: {}, of them {} turns of the moderator",
            room.turns_used, room.moderator_turns
        );
        let settings = &room.settings;
        let _ = write!(
            out,
            "- Guardrails: depth cap {}, {} turns for each agent in an hour, {} concurrent turns, \
             turn budget {}, duplicate window {} s, routing timeout {} s, {} turns of the \
             moderator in an hour, {} waiting messages for each agent\n\n",
            limit_text(settings.depth_cap),
            limit_text(settings.turns_per_agent_per_hour),
            limit_text(settings.concurrent_turns),
            limit_text(settings.turn_budget),
            settings.duplicate_window_secs,
            settings.routing_timeout_secs,
            limit_text(settings.moderator_turns_per_hour),
            limit_text(settings.waiting_per_agent)
        );
        out.push_str("### Brief\n\n");
        if room.brief.is_empty() {
            out.push_str("*No brief.*\n\n");
        } else {
            out.push_str(&fenced(&room.brief, ""));
            out.push('\n');
        }
        out.push_str("## Members\n\n");
        out.push_str(
            "| Name | Role | About | Kind | Moderator | Provider | Model | Effort \
             | Permission preset | Branch | Worktree | Joined at | Removed |\n",
        );
        out.push_str(
            "| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |\n",
        );
        for member in &export.members {
            out.push_str(&member_row(member, room.full_auto));
        }
        out.push('\n');
        prompts(&mut out, &export.members);
        out.push_str("## Timeline\n\n");
        if export.messages.is_empty() && export.events.is_empty() {
            out.push_str("*No messages.*\n\n");
        } else {
            out.push_str(LEGEND);
        }
        let mut decisions = export.decisions.iter().peekable();
        let mut events = export.events.iter().peekable();
        let mut emit_events = |out: &mut String, upto: Seq, writer: &Self| {
            while let Some(event) = events.next_if(|event| event.at_seq <= upto) {
                writer.event(out, event);
            }
        };
        for message in &export.messages {
            emit_events(&mut out, message.seq - 1, self);
            self.message(&mut out, message);
            while let Some(decision) = decisions.next_if(|decision| decision.seq <= message.seq) {
                self.decision(&mut out, decision);
            }
        }
        emit_events(&mut out, Seq::MAX, self);
        for decision in decisions {
            self.decision(&mut out, decision);
        }
        out.push_str("## Transcripts\n\n");
        out
    }

    fn page(&mut self, turns: &[TurnExport]) -> String {
        let mut out = String::new();
        for turn in turns {
            let Some(opened) = self.cursor.place(&turn.turn.member) else {
                tracing::debug!("a turn of a member that is not in the export is left out");
                continue;
            };
            self.open_agents(&mut out, &opened);
            self.has_turn = true;
            self.turn(&mut out, turn);
        }
        out
    }

    fn tail(&mut self) -> String {
        let mut out = String::new();
        let rest = self.cursor.rest();
        self.open_agents(&mut out, &rest);
        self.close_agent(&mut out);
        out
    }
}

/// The text under `## Timeline` of a room with messages.
pub(crate) const LEGEND: &str = "Each message shows its routing state. A decision is the italic line right \
     after its message. A gate decision names the decider (the moderator or the human), the action \
     (allow, redirect or refuse), the members that got the message, the reason, and the number of \
     the decision notice: the message of the kind `decision` that told the sender. Only the \
     sender, the moderator and the human read a decision notice. In the app, the buttons Deliver, \
     Redirect and Dismiss of the human give allow, redirect and refuse by \"human\", and Continue \
     of a message of an agent to another agent that the depth cap held gives allow by \"human\". A message of an agent to another agent before the `gate_notice` line of a room of an \
     earlier version was delivered with no gate decision.\n\n";

/// A count limit of the room settings: its number, or "unlimited" for no
/// limit (issue #447).
fn limit_text(limit: Option<u32>) -> String {
    limit.map_or_else(|| "unlimited".to_owned(), |value| value.to_string())
}

/// The routing state of a message. A state in which the message waits or
/// got no delivery has its meaning (`docs/design-m5.md`, section 4.2).
fn routing(state: RoutingState) -> String {
    let meaning = match state {
        RoutingState::StoredOnly => "stored only: no agent got it",
        RoutingState::NeedsRouting => "waiting for the moderator",
        RoutingState::NeedsHuman => "waiting for a decision: the human is asked",
        RoutingState::Capped => "held by the depth cap",
        RoutingState::Addressed
        | RoutingState::Routed
        | RoutingState::Dismissed
        | RoutingState::Answered => return format!("routing {}", state.as_str()),
    };
    format!("routing {} ({meaning})", state.as_str())
}

/// `## Prompts`: the prompt of each agent, also of a removed one, in a
/// fenced block (decision P19).
fn prompts(out: &mut String, members: &[Member]) {
    out.push_str("## Prompts\n\n");
    let agents: Vec<&Member> = members
        .iter()
        .filter(|member| member.kind != MemberKind::Human)
        .collect();
    if agents.is_empty() {
        out.push_str("*No agents.*\n\n");
    }
    for member in agents {
        let _ = write!(out, "### {}\n\n", inline(&quote(&member.name)));
        if member.prompt.is_empty() {
            out.push_str("*No prompt.*\n\n");
        } else {
            out.push_str(&fenced(&member.prompt, ""));
            out.push('\n');
        }
    }
}

/// One row of the member table. Each text is a quoted string with `|`
/// escaped; no token hash, session ID or status (section 8.1).
fn member_row(member: &Member, room_full_auto: bool) -> String {
    let text = |value: Option<&str>| value.map_or_else(|| "-".to_owned(), |v| inline(&quote(v)));
    let cells = [
        inline(&quote(&member.name)),
        if member.role.is_empty() {
            "-".to_owned()
        } else {
            inline(&quote(&member.role))
        },
        // Issue #428: the description of the agent for the other members.
        if member.about.is_empty() {
            "-".to_owned()
        } else {
            inline(&quote(&member.about))
        },
        member.kind.as_str().to_owned(),
        if member.is_moderator { "yes" } else { "no" }.to_owned(),
        text(member.provider.as_ref().map(|provider| provider.as_str())),
        text(member.model.as_deref()),
        member
            .effort
            .map_or_else(|| "-".to_owned(), |effort| effort.as_str().to_owned()),
        preset_cell(member, room_full_auto),
        text(member.branch.as_deref()),
        text(member.worktree_path.as_deref()),
        format!("#{}", member.joined_seq),
        member
            .removed_at
            .map_or_else(|| "-".to_owned(), super::utc_time),
    ];
    format!("| {} |\n", cells.join(" | "))
}

/// The preset cell of a member row (issue #500; `docs/design-m3.md`,
/// section 19.2): the own preset of the row, and the preset that the agent
/// runs with when the room switch changes it. `-` for the human. A removed
/// member does not run, and the switch never applies to the moderator, so
/// both show their own preset (review of PR #516).
fn preset_cell(member: &Member, room_full_auto: bool) -> String {
    let Some(own) = member.permission_preset else {
        return "-".to_owned();
    };
    if member.kind == MemberKind::Human || member.removed_at.is_some() || member.is_moderator {
        return own.as_str().to_owned();
    }
    let effective = member.effective_preset(room_full_auto);
    if room_full_auto && effective != own {
        format!(
            "{} (room switch; own preset {})",
            effective.as_str(),
            own.as_str()
        )
    } else {
        own.as_str().to_owned()
    }
}

/// `text` in a fenced block with the info string `info`. The fence is one
/// backtick longer than the longest backtick run of `text`, and at least
/// three backticks.
pub fn fenced(text: &str, info: &str) -> String {
    let mut longest = 0_usize;
    let mut run = 0_usize;
    for c in text.chars() {
        if c == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat((longest + 1).max(3));
    let mut out = String::with_capacity(text.len() + 2 * fence.len() + info.len() + 3);
    out.push_str(&fence);
    out.push_str(info);
    out.push('\n');
    out.push_str(text);
    if !text.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&fence);
    out.push('\n');
    out
}

/// A text on one line of Markdown: each ASCII punctuation character that
/// Markdown reads gets a backslash, so that the text makes no emphasis, no
/// link, no HTML and no table cell break. The text must be one line already
/// (a quoted string).
pub fn inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(
            c,
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '#' | '|' | '~' | '!' | '&'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}
