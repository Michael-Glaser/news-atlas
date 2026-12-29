//! `knowledge` — one bounded, model-driven pass over the ontology.
//!
//! This is the writer's half of the knowledge layer. The window cannot write the
//! archive, so a click on the Ontology page is a request row; [`Pipeline::knowledge`]
//! is what that row becomes: one agent turn with the ontology tools, the archive's
//! read tools and a task in words. What to read, which predicate fits, what to assert
//! and which claim to reject are the model's decisions — this file names the task and
//! bounds the turn, nothing else.
//!
//! There is no second phase and no fixed order. A research pass has one because
//! reading without filing was measured; a knowledge pass has the opposite shape: the
//! model may define a type, read three stories, assert two relations and answer, or it
//! may find that the archive already knows the subject and say so. The only rule this
//! file enforces is the one the schema enforces: a claim names a predicate the registry
//! holds and, when it names an article, an article the archive holds.
//!
//! The pass starts by seeding the vocabulary from the archive's own entity types
//! ([`atlas_ontology::write::seed`]): types the model wrote while reading, plus the
//! three structural predicates. That is data, not a vocabulary this crate invented —
//! and it makes the first pass useful before the model has defined anything.

use std::sync::Arc;

use serde_json::{json, Value};

use atlas_ai::agent::{self, AgentConfig, Event};

/// The task text. The model is told what kind of pass this is; the rest is its call.
pub const KNOWLEDGE_PROMPT: &str = "You are ATLAS, working on this machine's knowledge layer. \
The layer is typed: a type says what a name is, a predicate says how two things relate, and a claim \
is one relation with a confidence and the article that supports it.

You decide what to read and what to assert. Work in this order, but skip a step that has nothing \
to add:
1. ontology_schema, always first: it tells you which types and predicates exist.
2. Read the stories that bear on the task (search_news, get_article, entity_profile). A relation \
   you cannot point at in an article is not asserted.
3. Define a type or predicate only when none in the schema fits; reuse is better than a synonym.
4. ontology_assert one relation at a time: subject, predicate, object or value, article_id, and a \
   short quote from that article. Confidence is a judgement, not a ritual: 0.5 for a single \
   clear sentence, 0.8 only when the page states the relation outright.
5. On a review task, read the claim's evidence and call ontology_review with accepted or \
   rejected; never leave a claim you examined untouched.
6. Finish with 2-4 sentences: what you added, what you could not support, and what the reader \
   should look at next.

Never invent an entity, an article id, a quote or a date. Entities must already be in the archive \
(use search_news first); the tools refuse a name that is not. A claim without evidence is worse \
than no claim.";

/// How many model turns one knowledge pass may take.
pub const KNOWLEDGE_STEPS: usize = 10;

/// The tools a knowledge pass may use: the ontology, and enough of the archive to
/// find the story a claim rests on.
pub const KNOWLEDGE_MENU: [&str; 12] = [
    "ontology_schema",
    "ontology_define_type",
    "ontology_define_predicate",
    "ontology_assert",
    "ontology_query",
    "ontology_path",
    "ontology_review",
    "search_news",
    "get_article",
    "entity_profile",
    "graph_neighbors",
    "stats",
];

impl crate::Pipeline {
    /// Run one knowledge pass and answer what it did.
    ///
    /// `task` is `build`, `extend` or `review`; `subject` is the entity the reader
    /// named (empty for `build`); `claim` is the id a `review` is about. The result is
    /// the shape `serve` logs: `ok`, `answer`, `steps`, `tool_calls`, `claims` (rows the
    /// archive gained) and the tools in order.
    pub fn knowledge(
        self: &Arc<Self>,
        task: &str,
        subject: &str,
        claim: i64,
        why: &str,
    ) -> Value {
        let Some(client) = self.agent() else {
            return json!({
                "ok": false,
                "error": "local model not reachable - start the model server with the start script (run.sh on macOS and Linux, run.ps1 on Windows) and retry",
            });
        };
        if !self.model().online() {
            return json!({
                "ok": false,
                "error": "local model not reachable - start the model server with the start script (run.sh on macOS and Linux, run.ps1 on Windows) and retry",
            });
        }
        let task = match task.trim().to_ascii_lowercase().as_str() {
            "review" => "review",
            "build" => "build",
            _ => "extend",
        };
        // The archive's own types become the registry's first entries, and the three
        // structural predicates appear if they are not there. Idempotent, and it writes
        // no claim: the model still decides every statement.
        let _ = self.store().in_transaction(|conn| {
            atlas_ontology::write::seed(conn)
                .map_err(|error| atlas_store::StoreError::new(error.to_string()))
        });
        let subject = crate::scrub(subject).chars().take(160).collect::<String>();
        let why = crate::scrub(why).chars().take(300).collect::<String>();
        let focus = match task {
            "build" => "Build the ontology. Start from the types the archive's entities already \
                        carry and read the newest stories; assert what they support."
                .to_string(),
            "review" => format!(
                "Review claim #{claim} about {}. Read its evidence, then accept or reject it. \
                 Subject: {}",
                if subject.is_empty() { "this archive" } else { &subject },
                atlas_ai::prompts::field_line(&subject, 160)
            ),
            _ => format!(
                "Deepen what the archive knows about {}. Find the stories that name it, read \
                 them, and assert the relations they state.",
                if subject.is_empty() { "the newest reporting" } else { &subject }
            ),
        };
        let mut prompt = format!("{KNOWLEDGE_PROMPT}\n\nTask: {task}\n{focus}");
        if !why.is_empty() {
            prompt.push_str(&format!("\nThe reader's reason: {}", atlas_ai::prompts::field_line(&why, 300)));
        }
        let before = self.claim_count();
        let registry = crate::handlers::registry_named(
            Arc::clone(self),
            Some(&KNOWLEDGE_MENU[..]),
        );
        let budgets = self.budgets();
        let config = AgentConfig {
            max_steps: KNOWLEDGE_STEPS,
            ..AgentConfig::default().using(&budgets)
        };
        let mut live = crate::live::LiveStatus::start(
            crate::live::status_path_for_root(&self.config.root),
            "knowledge",
            if subject.is_empty() { &task } else { &subject },
            "reading the knowledge layer",
            config.max_steps,
            None,
        );
        let mut tools: Vec<String> = Vec::new();
        let mut events = 0usize;
        let outcome = agent::run(
            client.as_ref(),
            &registry,
            &config,
            &[],
            &prompt,
            &mut |event| {
                events += 1;
                match &event {
                    Event::Thinking { step, delta } => live.push_thinking(*step, delta),
                    Event::ToolCall { step, call } => {
                        tools.push(call.name.clone());
                        live.set_phase("knowledge", *step, config.max_steps, Some(&call.name));
                    }
                    Event::ToolResult { name, result, error, .. } => {
                        if *error {
                            live.log(&format!("{name}: the tool refused the call"));
                        } else if let Some(status) = result.get("status").and_then(Value::as_str) {
                            live.log(&format!("{name}: {status}"));
                        }
                    }
                    _ => {}
                }
                atlas_ai::Control::Continue
            },
        );
        let after = self.claim_count();
        match outcome {
            Ok(outcome) => json!({
                "ok": true,
                "answer": outcome.content,
                "steps": outcome.steps,
                "tool_calls": outcome.tool_calls,
                "claims": (after - before).max(0),
                "tools": tools,
                "events": events,
            }),
            Err(error) => json!({
                "ok": false,
                "error": crate::scrub(&error.to_string()),
                "steps": 0,
                "tool_calls": tools.len(),
                "claims": (after - before).max(0),
                "tools": tools,
                "events": events,
            }),
        }
    }

    /// How many claims the archive holds; `0` when the tables are not there yet.
    fn claim_count(&self) -> i64 {
        self.store()
            .query_one("SELECT count(*) AS c FROM onto_claims", &[])
            .ok()
            .flatten()
            .and_then(|row| row.int("c"))
            .unwrap_or(0)
    }
}
