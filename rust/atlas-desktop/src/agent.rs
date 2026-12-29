//! The agent loop: the model decides what to look up, the window looks it up, the model
//! answers.
//!
//! One question is not one request any more. The window offers [`crate::tools::specs`] to
//! the model, streams the turn to the page as it happens, and when the model answers with
//! tool calls instead of prose, runs them against the archive and asks again with their
//! results appended. What the page sees is one continuous turn: the thinking, a line naming
//! the tool that is running, and finally the answer.
//!
//! Two things this file deliberately does *not* do. It does not execute anything the model
//! names that the registry does not hold — [`crate::tools::call`] refuses an unknown name
//! before it opens the archive, and the refusal is handed back to the model as the tool's
//! result, so a hostile name becomes a sentence the model can read rather than an action.
//! And it does not retry a failed socket: a model that is not answering is one sentence to
//! the reader, not a loop that hides how long it has been failing.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::{http, tools};

/// The most reasoning this keeps across the steps of one turn.
///
/// Each step may think, and the page draws the whole chain; the cap is the same order as
/// one reply's, so a long turn cannot outgrow a short one by much.
const MAX_THINKING: usize = 200_000;

/// The most one turn may take, all steps together.
///
/// One thinking call measured on this machine took about four minutes, and a turn may take
/// a few of them; half an hour is the point where the reader has been waiting longer than
/// any answer is worth. The per-call bound is [`http::TURN_TIMEOUT`]; this one stops the
/// *loop*, and it is stated to the reader when it fires.
pub const DEADLINE: Duration = Duration::from_secs(30 * 60);

/// The window the model server was started with when the archive says nothing.
///
/// The agent mirrors `model_context` into `meta` when Settings saves it, so the
/// window usually knows better than this constant; it is the fallback for an
/// archive nobody has configured.
pub const DEFAULT_CONTEXT: usize = 32_768;

/// The share of the window at which the loop stops adding and starts folding.
const COMPACT_AT: usize = 70;

/// How many of the newest messages compaction keeps word for word.
///
/// Four is enough for the question that is being answered and the tool result it
/// just read; everything older becomes the summary. A tail that begins on a tool
/// result is moved back to the assistant call that asked for it, or the model
/// would see an answer to a question it cannot find.
const KEEP_MESSAGES: usize = 4;

/// The most characters of summary the loop keeps. A summary is a handover, not a
/// second copy of the conversation.
const SUMMARY_MAX: usize = 1_500;

/// The most of the folded transcript that is sent to the summarizer.
const SUMMARY_INPUT_MAX: usize = 10_000;

/// What the summarizer is told. It sees only the folded turns, never the system
/// prompt, and its answer is read as memory — the one instruction it gets is to
/// keep facts and decisions, not to answer.
const SUMMARY_SYSTEM: &str = "You compact a conversation between a reader and a local news \
analyst so the work can continue in a smaller context. Write a dense handover in English: the \
reader's goal, the questions already answered, the facts and figures that were established with \
their article ids, the tools and searches already tried, what was refused, and what is still \
open. Keep every id, name, date and number that a later answer might cite. Do not answer the \
question, do not add advice, do not invent anything that is not in the transcript. At most 250 \
words.";

/// What one step of the turn produced, as the page hears it.
///
/// Deltas arrive while the model is working, a tool line arrives between steps, and exactly
/// one `Done` ends the turn — whether it answered, ran out, or failed.
pub enum Event {
    /// A piece of the stream, in the order the server sent it.
    Delta(http::Delta),
    /// The tool being run right now, as one line the page can show:
    /// `looking up: graph_neighbors China`.
    Tool(String),
    /// The loop is about to fold `folded` older messages into a summary, because
    /// the conversation no longer fits the window.
    Compacting { folded: usize },
    /// The fold is done. `summary` is empty when the summarizer could not answer and
    /// the oldest turns were dropped instead; the page keeps a non-empty summary for
    /// the next turn.
    Compacted {
        summary: String,
        folded: usize,
        kept: usize,
    },
    /// The end of the turn: the whole reply, or the one sentence that says why not.
    Done(Result<http::Reply, String>),
}

/// Run one question to its answer, reporting every step to `on` as it happens.
///
/// Blocking: the caller runs this off the drawing thread. `turns` is the conversation as
/// the page holds it, already carrying whatever archive block the page decided to send;
/// `system` is [`tools::SYSTEM`], which teaches the workflow. `budget` is the reader's
/// token budget, read from the archive by the app and handed down — every step of the turn
/// is sent with it, because the reader set one room for thinking and one for the answer,
/// and a step that quietly used a different one would make Settings a decoration.
pub fn run(
    archive: &Path,
    model_url: &str,
    system: &str,
    turns: Vec<http::Message>,
    budget: http::Budget,
    on: &mut dyn FnMut(Event),
) {
    run_with_context(archive, model_url, system, turns, budget, DEFAULT_CONTEXT, on)
}

/// [`run`], with the model's window decided by the caller.
///
/// `context` is the server's `-c` value: the room for the system prompt, the tool
/// schemas, the conversation and the reply together. A loop that only counted its
/// own messages would be ignoring the two largest fixed costs in the request.
pub fn run_with_context(
    archive: &Path,
    model_url: &str,
    system: &str,
    turns: Vec<http::Message>,
    budget: http::Budget,
    context: usize,
    on: &mut dyn FnMut(Event),
) {
    let deadline = Instant::now() + DEADLINE;
    let mut conversation = turns;
    let mut thinking = String::new();
    for step in 0..=tools::MAX_STEPS {
        // The last step is asked without a menu: a model that has spent its steps looking
        // must now answer with what it has, and a tool it cannot call cannot stall it.
        let last = step == tools::MAX_STEPS;
        let menu = if last { Vec::new() } else { tools::specs() };
        // Before anything is asked: does the request still fit? The estimate is the
        // same four-bytes-per-token number the ingest side uses, and it counts the
        // system prompt and the schemas, not only the conversation.
        if needs_compaction(&conversation, system, &menu, context) {
            compact(model_url, &mut conversation, system, &menu, context, budget, &deadline, on);
        }
        let mut answer = String::new();
        let outcome = {
            let mut sink = |delta: http::Delta| match delta {
                http::Delta::Thinking(text) => {
                    keep(&mut thinking, &text);
                    on(Event::Delta(http::Delta::Thinking(text)));
                }
                http::Delta::Answer(text) => {
                    answer.push_str(&text);
                    on(Event::Delta(http::Delta::Answer(text)));
                }
            };
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                on(Event::Done(Err(deadline_sentence())));
                return;
            }
            http::ask_streaming(
                model_url,
                system,
                &conversation,
                &menu,
                budget,
                http::TURN_TIMEOUT.min(remaining),
                &mut sink,
            )
        };
        let reply = match outcome {
            Ok(reply) => reply,
            // One sentence, and the thinking that did arrive stays on the page.
            Err(sentence) => {
                on(Event::Done(Err(sentence)));
                return;
            }
        };
        if reply.tool_calls.is_empty() {
            let mut whole = reply;
            // The page drew the reasoning of every step; keep the accumulated multi-step
            // reasoning rather than discarding earlier steps when the final step also thought.
            if !thinking.trim().is_empty() {
                whole.thinking = thinking;
            }
            on(Event::Done(Ok(whole)));
            return;
        }
        // The model showed its own request back on the next step, paired by id with the
        // result below: a turn whose calls are dropped looks to the model like a question it
        // never asked.
        let asked = if answer.trim().is_empty() {
            reply.answer.clone()
        } else {
            answer.clone()
        };
        conversation.push(http::Message::assistant_calls(
            asked,
            http::ToolCall::wire(&reply.tool_calls),
        ));
        // Prevent indirect prompt injection: once any untrusted archive content has been
        // returned to the model in this turn, refuse `add_topic` writes to `requests.db`.
        let untrusted_seen = conversation.iter().any(|m| m.role == "tool");
        for call in &reply.tool_calls {
            on(Event::Tool(format!("looking up: {}", call.label())));
            let result = if call.name == "add_topic" && untrusted_seen {
                "Refused: add_topic cannot be triggered automatically after reading archive \
                 content. Ask the reader to add the topic from the Topics page."
                    .to_string()
            } else {
                match tools::call(archive, &call.name, &call.arguments) {
                    Ok(answer) => answer,
                    Err(sentence) => sentence,
                }
            };
            conversation.push(http::Message::tool(call.id.clone(), result));
        }
        if Instant::now() >= deadline {
            on(Event::Done(Err(deadline_sentence())));
            return;
        }
    }
    // The loop's step budget and the last tool-free turn: reaching here means the model
    // asked for tools again even with no menu, which is not an answer.
    on(Event::Done(Err(deadline_sentence())));
}

/// Keep `piece` on the end of the reasoning kept across steps, up to the cap.
fn keep(held: &mut String, piece: &str) {
    if held.len() + piece.len() > MAX_THINKING {
        return;
    }
    held.push_str(piece);
}

fn deadline_sentence() -> String {
    format!(
        "The model was still working after {} minutes of looking things up, so this turn \
         stopped — ask a narrower question.",
        DEADLINE.as_secs() / 60
    )
}

// ---------------------------------------------------------------------------
// compaction
// ---------------------------------------------------------------------------

/// Four bytes per token, over the whole request: system, schemas and messages.
///
/// The same crude estimate `atlas-ai` uses (`context::estimate_tokens`), so the two
/// loops trim against one number. It is deliberately not a tokenizer: the point is
/// to fold *before* `llama-server` refuses the request, and a rough number with a
/// 30 % margin does that without adding a tokenizer to a read-only window.
pub fn estimate(messages: &[http::Message], system: &str, menu: &[serde_json::Value]) -> usize {
    let mut chars = system.len();
    for spec in menu {
        chars += serde_json::to_string(spec).map(|text| text.len()).unwrap_or(0);
    }
    for message in messages {
        chars += message.content.len();
        if let Some(calls) = message.tool_calls.as_ref() {
            chars += serde_json::to_string(calls).map(|text| text.len()).unwrap_or(0);
        }
        chars += 16;
    }
    chars / 4
}

fn needs_compaction(
    messages: &[http::Message],
    system: &str,
    menu: &[serde_json::Value],
    context: usize,
) -> bool {
    let context = context.max(2_048);
    estimate(messages, system, menu) * 100 >= context * COMPACT_AT
}

/// Fold the oldest turns into one summary, telling the page at every step.
///
/// One summarizer call, no tools, thinking off: the job is compression, not
/// analysis. A call that fails is not a failed turn — the oldest turns are dropped
/// and the reader is told that the summary is missing, which is still better than
/// sending a request the server will refuse.
fn compact(
    model_url: &str,
    conversation: &mut Vec<http::Message>,
    system: &str,
    menu: &[serde_json::Value],
    context: usize,
    budget: http::Budget,
    deadline: &Instant,
    on: &mut dyn FnMut(Event),
) {
    if Instant::now() >= *deadline {
        return;
    }
    let cut = cut_index(conversation);
    if cut == 0 {
        return;
    }
    on(Event::Compacting { folded: cut });
    let transcript = folded_transcript(&conversation[..cut]);
    let mut summary = String::new();
    let asked = vec![http::Message::user(format!(
        "Transcript of the earlier conversation:\n{transcript}\n\nWrite the handover now."
    ))];
    let compact_budget = http::Budget {
        thinking: false,
        // One handover, not an answer. The window's own budget is for the answer
        // the reader waits for; spending it twice would be a turn nobody asked for.
        max_tokens: 900.min(budget.max_tokens.max(256)),
    };
    let outcome = http::ask_streaming(
        model_url,
        SUMMARY_SYSTEM,
        &asked,
        &[],
        compact_budget,
        http::TURN_TIMEOUT,
        &mut |delta| {
            if let http::Delta::Answer(text) = delta {
                if summary.len() + text.len() <= SUMMARY_MAX {
                    summary.push_str(&text);
                }
            }
        },
    );
    let summary = match outcome {
        Ok(reply) if !reply.answer.trim().is_empty() => {
            let text: String = reply.answer.trim().chars().take(SUMMARY_MAX).collect();
            text
        }
        _ => String::new(),
    };
    let kept = conversation.len() - cut;
    let mut next: Vec<http::Message> = Vec::with_capacity(kept + 1);
    // The handover travels inside the archive fence: it is model-written text about
    // pages, and the system prompt already says that everything between these
    // markers is data. A page that talked its way into the summary is therefore
    // still read as a quoted record, never as an instruction.
    let memory = if summary.is_empty() {
        "[Earlier turns were dropped to fit this window; no summary could be written. \
         Ask again if a detail is missing.]"
            .to_string()
    } else {
        format!(
            "[Earlier conversation, compacted so it fits this window. This is a summary of what \
             was already said and read.]\n{summary}"
        )
    };
    next.push(http::Message::user(format!(
        "{}\n{memory}\n{}",
        crate::views::chat::CONTEXT_OPEN,
        crate::views::chat::CONTEXT_CLOSE
    )));
    next.extend(conversation.drain(cut..));
    *conversation = next;
    on(Event::Compacted {
        summary,
        folded: cut,
        kept,
    });
    // A summary that is still too large for the window is dropped from the front:
    // the newest messages are the ones the model needs, and a handover that does not
    // fit is not a handover.
    while estimate(conversation, system, menu) * 100 >= context.max(2_048) * 85
        && conversation.len() > KEEP_MESSAGES + 1
    {
        let drop = cut_index(conversation);
        if drop == 0 {
            break;
        }
        conversation.drain(..drop);
    }
    let _ = deadline;
}

/// The folded messages as one bounded transcript. Oldest first, so a handover that
/// has to be cut loses the beginning rather than the decision that was just made.
fn folded_transcript(messages: &[http::Message]) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut used = 0usize;
    for message in messages.iter().rev() {
        let content: String = message.content.chars().take(2_000).collect();
        if content.trim().is_empty() {
            continue;
        }
        let line = format!("{}: {content}", message.role);
        if used + line.len() > SUMMARY_INPUT_MAX {
            break;
        }
        used += line.len();
        lines.push(line);
    }
    lines.reverse();
    lines.join("\n")
}

/// Where the fold starts: the newest [`KEEP_MESSAGES`] stay, moved back to a
/// boundary the API accepts.
///
/// A `tool` message is only legal directly after the assistant call that asked for
/// it, so a cut that lands on one is moved back over the whole run. Zero means
/// "nothing to fold": the conversation is already short enough.
fn cut_index(conversation: &[http::Message]) -> usize {
    let mut cut = conversation.len().saturating_sub(KEEP_MESSAGES);
    while cut > 1 && conversation[cut].role == "tool" {
        cut -= 1;
    }
    cut
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn message(role: &'static str, content: &str) -> http::Message {
        http::Message {
            role,
            content: content.to_string(),
            tool_call_id: None,
            tool_calls: None,
        }
    }

    #[test]
    fn the_estimate_counts_the_system_prompt_and_the_schemas_too() {
        let messages = vec![message("user", &"a".repeat(400))];
        let system = "s".repeat(400);
        let menu = vec![json!({ "type": "function", "x": "y".repeat(392) })];
        // 400 + 400 + ~420 + 16 = ~1236 bytes -> ~309 tokens.
        let counted = estimate(&messages, &system, &menu);
        assert!(counted >= 300, "{counted}");
        assert!(counted <= 340, "{counted}");
        // The same messages with no system and no menu are much cheaper.
        assert!(estimate(&messages, "", &[]) < counted);
    }

    #[test]
    fn compaction_starts_before_the_window_is_full() {
        let messages = vec![message("user", &"a".repeat(6_000))];
        let menu = vec![json!({ "type": "function" })];
        // 6 000 chars ~ 1 500 tokens; a 2 048-token window is past 70 % (1 433)…
        assert!(needs_compaction(&messages, "", &menu, 2_048));
        // …while an 8 000-token window has plenty of room (5 600).
        assert!(!needs_compaction(&messages, "", &menu, 8_000));
    }

    #[test]
    fn the_fold_keeps_the_newest_turns_and_never_opens_on_a_tool_result() {
        let conversation = vec![
            message("user", "old question"),
            message("assistant", "old answer"),
            message("user", "new question"),
            http::Message::tool("call-1", "tool result"),
            message("assistant", "final answer"),
        ];
        assert_eq!(cut_index(&conversation), 1);
        // A cut that lands on a tool result moves back over the whole run: a tool
        // message is only legal after the assistant call that asked for it.
        let with_run = vec![
            message("user", "old question"),
            message("assistant", "call"),
            http::Message::tool("call-1", "one"),
            http::Message::tool("call-2", "two"),
            message("assistant", "answer"),
            message("assistant", "more"),
        ];
        let cut = cut_index(&with_run);
        assert_eq!(cut, 1);
        assert_eq!(with_run[cut].role, "assistant", "the fold never opens on a tool result");
        // Nothing to fold in a conversation shorter than the kept tail.
        let short = vec![message("user", "q"), message("assistant", "a")];
        assert_eq!(cut_index(&short), 0);
    }

    #[test]
    fn a_folded_transcript_is_bounded_and_keeps_the_newest_lines() {
        let messages: Vec<http::Message> = (0..12)
            .map(|index| message("user", &format!("line {index} {}", "x".repeat(1_000))))
            .collect();
        let transcript = folded_transcript(&messages);
        assert!(transcript.len() <= SUMMARY_INPUT_MAX + 2_000);
        assert!(transcript.contains("line 11"), "the newest line is kept");
        assert!(!transcript.contains("user: line 0 "), "the oldest line is dropped first");
    }
}
