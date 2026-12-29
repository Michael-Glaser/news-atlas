//! Ontology: the archive's vocabulary and the claims the model filed with evidence.
//!
//! The Graph page asks *what appeared next to what*; this page answers *what the app
//! believes, why, and since when*. Three columns, one decision each: the vocabulary
//! (types and predicates, with how many claims use them), the claims themselves
//! (filterable in memory — the page reads 160 rows once and never per keystroke), and
//! the one claim that is open, with the articles that support it.
//!
//! Nothing here is a fixed schema. The types are the ones the model gave the archive's
//! entities, the predicates are the ones it defined while reading, and the three seed
//! predicates (`related_to`, `part_of`, `same_as`) are structural. The page draws what
//! is there; when nothing is, it offers the one action the window has: a request row
//! the agent may act on. It never decides a fact, and it never promotes a claim: the
//! status is the model's, and `proposed` is drawn as `proposed`.

use std::path::Path;

use egui::{Color32, RichText};

use crate::data::{Archive, Knowledge};
use crate::theme;
use crate::views::{card, heading, nf};

/// How many claims the page keeps in memory. The archive's read caps at
/// `atlas_ontology::MAX_ROWS` (200); 160 leaves room for the rows a filter hides.
pub const WORKING_SET: usize = 160;

/// The status filter, as the reader sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    All,
    Proposed,
    Accepted,
    Rejected,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Status::All => "All",
            Status::Proposed => "Proposed",
            Status::Accepted => "Accepted",
            Status::Rejected => "Rejected",
        }
    }

    fn matches(self, claim: &atlas_ontology::Claim) -> bool {
        match self {
            Status::All => true,
            Status::Proposed => claim.status == "proposed",
            Status::Accepted => claim.status == "accepted",
            Status::Rejected => claim.status == "rejected",
        }
    }
}

/// The page's own state. The data is filled by the shell on the frame that reads;
/// everything else is the reader's filter and one open claim.
#[derive(Default)]
pub struct OntologyView {
    data: Knowledge,
    query: String,
    status: Status,
    predicate: Option<String>,
    kind: Option<String>,
    /// The claim the detail column is showing, and its evidence.
    selected: Option<i64>,
    evidence: Vec<atlas_ontology::Evidence>,
    /// The claim `evidence` was read for. A claim with *no* evidence rows would
    /// otherwise be re-read on every frame, because an empty list cannot say whether
    /// it is "not read yet" or "read, and there is nothing".
    evidence_for: Option<i64>,
    /// What the last request answered, on the page rather than in a log.
    said: String,
}

impl OntologyView {
    /// Take the rows the shell read. A selection that no longer exists is cleared,
    /// and with it the evidence — a detail column that outlives its row is a lie.
    pub fn fill(&mut self, data: Knowledge) {
        if let Some(id) = self.selected {
            if !data.claims.iter().any(|claim| claim.id == id) {
                self.selected = None;
                self.evidence.clear();
                self.evidence_for = None;
            }
        }
        self.data = data;
    }

    /// The counts the heading quotes.
    pub fn stats(&self) -> &atlas_ontology::Stats {
        &self.data.stats
    }

    /// Draw the page. Returns the story the reader asked to open, if any.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        archive: &Archive,
        queue: &Path,
    ) -> Option<i64> {
        heading(
            ui,
            "Ontology",
            "The vocabulary this archive thinks in, and every claim with the story behind it.",
        );
        self.summary(ui, queue);
        let mut opened = None;
        ui.add_space(theme::space::SM);
        let width = ui.available_width();
        let left = 232.0;
        let right = 316.0;
        let gap = theme::space::MD;
        let middle = (width - left - right - 2.0 * gap).max(260.0);
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(left, ui.available_height()),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| self.vocabulary(ui),
            );
            ui.add_space(gap);
            ui.allocate_ui_with_layout(
                egui::vec2(middle, ui.available_height()),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| self.claims(ui, queue),
            );
            ui.add_space(gap);
            ui.allocate_ui_with_layout(
                egui::vec2(right, ui.available_height()),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| opened = self.detail(ui, archive, queue),
            );
        });
        opened
    }

    /// One line of counts, and the note a fresh archive needs.
    fn summary(&mut self, ui: &mut egui::Ui, queue: &Path) {
        let stats = &self.data.stats;
        let line = format!(
            "{} types · {} predicates · {} claims · {} accepted · {} evidence rows · {} entities with a fact",
            nf(stats.types),
            nf(stats.predicates),
            nf(stats.claims),
            nf(stats.accepted),
            nf(stats.evidence),
            nf(stats.entities)
        );
        ui.label(theme::dim(&line));
        if !stats.newest.is_empty() {
            ui.label(theme::caption(&format!("newest claim {}", stats.newest)));
        }
        if !self.data.note.is_empty() {
            ui.add_space(theme::space::SM);
            card(ui, "Not there yet", "", |ui| {
                ui.label(theme::body(&self.data.note));
                if ui.button("Let the agent look").clicked() {
                    self.request(queue, "build", "", 0);
                }
            });
        }
    }

    /// Types and predicates: the vocabulary, with counts. A row is a filter.
    fn vocabulary(&mut self, ui: &mut egui::Ui) {
        card(ui, "Types", "what a name is", |ui| {
            if self.data.types.is_empty() {
                ui.label(theme::dim(
                    "No type yet. The agent adds the ones the archive's entities carry.",
                ));
            }
            egui::ScrollArea::vertical()
                .id_salt("ontology-types")
                .max_height(180.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for entry in &self.data.types {
                        let chosen = self.kind.as_deref() == Some(entry.name.as_str());
                        let text = format!("{}  {}", entry.name, nf(entry.entities));
                        if ui
                            .selectable_label(chosen, theme::body(&text))
                            .on_hover_text(format!(
                                "{} entities · {} claims\n{}",
                                entry.entities,
                                entry.claims,
                                if entry.note.is_empty() {
                                    "no note"
                                } else {
                                    &entry.note
                                }
                            ))
                            .clicked()
                        {
                            self.kind = if chosen { None } else { Some(entry.name.clone()) };
                        }
                    }
                });
        });
        ui.add_space(theme::space::SM);
        card(ui, "Predicates", "how two things relate", |ui| {
            if self.data.predicates.is_empty() {
                ui.label(theme::dim(
                    "No predicate yet. The agent defines one before it files a relation.",
                ));
            }
            egui::ScrollArea::vertical()
                .id_salt("ontology-predicates")
                .max_height(220.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for entry in &self.data.predicates {
                        let chosen = self.predicate.as_deref() == Some(entry.name.as_str());
                        let text = format!("{}  {}", entry.name, nf(entry.claims));
                        let hover = format!(
                            "{} claims\n{}\n{}",
                            entry.claims,
                            if entry.note.is_empty() {
                                "no note"
                            } else {
                                &entry.note
                            },
                            match (&entry.subject_type, &entry.object_type) {
                                (Some(s), Some(o)) => format!("{s} → {o}"),
                                _ => "any → any".to_string(),
                            }
                        );
                        if ui
                            .selectable_label(chosen, theme::body(&text))
                            .on_hover_text(hover)
                            .clicked()
                        {
                            self.predicate =
                                if chosen { None } else { Some(entry.name.clone()) };
                        }
                    }
                });
        });
        if self.kind.is_some() || self.predicate.is_some() {
            ui.add_space(theme::space::SM);
            if ui.button("Clear the vocabulary filter").clicked() {
                self.kind = None;
                self.predicate = None;
            }
        }
    }

    /// The claims, filtered in memory.
    fn claims(&mut self, ui: &mut egui::Ui, queue: &Path) {
        card(ui, "Claims", "newest first", |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.query)
                        .hint_text("filter…")
                        .desired_width(180.0),
                );
                for status in [
                    Status::All,
                    Status::Proposed,
                    Status::Accepted,
                    Status::Rejected,
                ] {
                    if ui
                        .selectable_label(self.status == status, theme::caption(status.label()))
                        .clicked()
                    {
                        self.status = status;
                    }
                }
            });
            ui.add_space(theme::space::XS);
            let visible: Vec<&atlas_ontology::Claim> =
                self.data.claims.iter().filter(|claim| self.keeps(claim)).collect();
            if visible.is_empty() {
                let sentence = if self.data.claims.is_empty() {
                    "No claim yet. Read a story, then ask the agent to name what it found."
                } else {
                    "No claim matches this filter."
                };
                ui.label(theme::dim(sentence));
                if self.data.claims.is_empty() {
                    ui.add_space(theme::space::SM);
                    if ui.button("Ask the agent to build the ontology").clicked() {
                        self.request(queue, "build", "", 0);
                    }
                }
                return;
            }
            ui.label(theme::caption(&format!(
                "{} of {} claims",
                visible.len(),
                self.data.claims.len()
            )));
            let mut clicked = None;
            egui::ScrollArea::vertical()
                .id_salt("ontology-claims")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for claim in visible {
                        let selected = self.selected == Some(claim.id);
                        if self.claim_row(ui, claim, selected).clicked() {
                            clicked = Some(claim.id);
                        }
                    }
                });
            if let Some(id) = clicked {
                self.selected = Some(id);
                self.evidence = Vec::new();
                self.evidence_for = None;
            }
        });
    }

    fn keeps(&self, claim: &atlas_ontology::Claim) -> bool {
        if !self.status.matches(claim) {
            return false;
        }
        if let Some(predicate) = &self.predicate {
            if &claim.predicate != predicate {
                return false;
            }
        }
        if let Some(kind) = &self.kind {
            if !claim.subject.kind.eq_ignore_ascii_case(kind)
                && !claim
                    .object
                    .as_ref()
                    .is_some_and(|object| object.kind.eq_ignore_ascii_case(kind))
            {
                return false;
            }
        }
        let needle = self.query.trim().to_lowercase();
        if needle.is_empty() {
            return true;
        }
        claim.subject.name.to_lowercase().contains(&needle)
            || claim.predicate.contains(&needle)
            || claim.object_text.to_lowercase().contains(&needle)
            || claim
                .object
                .as_ref()
                .is_some_and(|object| object.name.to_lowercase().contains(&needle))
    }

    /// One claim as a row: confidence, subject, predicate, object, evidence.
    ///
    /// The frame is the row's background, so the click target is the whole line and
    /// the selection is painted *under* the text rather than over it.
    fn claim_row(
        &self,
        ui: &mut egui::Ui,
        claim: &atlas_ontology::Claim,
        selected: bool,
    ) -> egui::Response {
        let fill = if selected {
            theme::SELECT
        } else {
            Color32::TRANSPARENT
        };
        let frame = egui::Frame::NONE
            .fill(fill)
            .inner_margin(egui::Margin::symmetric(6, 5));
        let response = frame
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        theme::number(&format!("{:.0}%", claim.confidence * 100.0))
                            .color(theme::DIM),
                    );
                    ui.label(theme::body(&claim.subject.name));
                    ui.label(
                        theme::caption(&claim.predicate.replace('_', " "))
                            .color(theme::DIM),
                    );
                    ui.label(theme::dim("→"));
                    match &claim.object {
                        Some(object) => {
                            ui.label(theme::body(&object.name));
                        }
                        None => {
                            ui.label(
                                theme::body(&format!("\u{201c}{}\u{201d}", claim.object_text))
                                    .italics(),
                            );
                        }
                    }
                    if claim.evidence > 0 {
                        ui.label(theme::caption(&format!(
                            "· {} {}",
                            claim.evidence,
                            if claim.evidence == 1 { "story" } else { "stories" }
                        )));
                    }
                    if claim.status != "proposed" {
                        ui.label(theme::caption(&claim.status).color(theme::DIM));
                    }
                });
            })
            .response;
        response
            .interact(egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    /// The open claim: its sentence, its provenance and the two requests.
    fn detail(
        &mut self,
        ui: &mut egui::Ui,
        archive: &Archive,
        queue: &Path,
    ) -> Option<i64> {
        let Some(id) = self.selected else {
            card(ui, "One claim", "", |ui| {
                ui.label(theme::dim(
                    "Select a claim to see the articles behind it, its confidence and who \
                     asserted it.",
                ));
            });
            return None;
        };
        let Some(claim) = self.data.claims.iter().find(|claim| claim.id == id).cloned() else {
            return None;
        };
        if self.evidence_for != Some(claim.id) {
            // The click is the read: a claim's evidence is not part of the page's working
            // set, and reading it for 160 rows would pay for 159 that are never opened.
            // `evidence_for` is what makes a claim with *no* evidence cost one read
            // rather than one per frame.
            self.evidence = archive.claim_evidence(claim.id);
            self.evidence_for = Some(claim.id);
        }
        let mut opened = None;
        card(ui, "Claim", &format!("#{}", claim.id), |ui| {
            ui.label(
                theme::body(&format!(
                    "{} —{}→ {}",
                    claim.subject.name,
                    claim.predicate.replace('_', " "),
                    match &claim.object {
                        Some(object) => object.name.clone(),
                        None => format!("\u{201c}{}\u{201d}", claim.object_text),
                    }
                ))
                .strong(),
            );
            ui.add_space(theme::space::XS);
            ui.label(theme::dim(&format!(
                "confidence {:.0}% · {} · asserted by {}",
                claim.confidence * 100.0,
                claim.status,
                claim.asserted_by
            )));
            ui.label(theme::caption(&format!(
                "first seen {} · last seen {}",
                if claim.first_seen.is_empty() {
                    "—"
                } else {
                    &claim.first_seen
                },
                if claim.last_seen.is_empty() {
                    "—"
                } else {
                    &claim.last_seen
                }
            )));
            ui.add_space(theme::space::SM);
            ui.label(theme::section_label("Evidence"));
            if self.evidence.is_empty() {
                ui.label(theme::dim(
                    "No article is filed as evidence: the model asserted this without \
                     pointing at a story.",
                ));
            }
            for evidence in &self.evidence {
                let title = if evidence.title.is_empty() {
                    format!("#{} (the story is no longer in the archive)", evidence.article_id)
                } else {
                    format!("#{} {}", evidence.article_id, evidence.title)
                };
                if ui
                    .add(egui::Button::new(theme::body(&title)).frame(false))
                    .on_hover_text(format!(
                        "{} · {}",
                        if evidence.publisher.is_empty() {
                            "unknown publisher"
                        } else {
                            &evidence.publisher
                        },
                        if evidence.published.is_empty() {
                            "no date"
                        } else {
                            &evidence.published
                        }
                    ))
                    .clicked()
                {
                    opened = Some(evidence.article_id);
                }
                if !evidence.quote.is_empty() {
                    ui.label(
                        RichText::new(format!("\u{201c}{}\u{201d}", evidence.quote))
                            .size(theme::size::SMALL)
                            .color(theme::DIM),
                    );
                }
                ui.add_space(theme::space::XS);
            }
            ui.add_space(theme::space::SM);
            ui.horizontal_wrapped(|ui| {
                if ui.button("Ask the agent to review").clicked() {
                    let payload = crate::requests::ontology_payload(
                        "review",
                        &claim.subject.name,
                        claim.id,
                        "the reader opened this claim",
                    );
                    self.say(queue, &payload);
                }
                if ui.button("Ask the agent to look deeper").clicked() {
                    let payload = crate::requests::ontology_payload(
                        "extend",
                        &claim.subject.name,
                        claim.id,
                        "the reader asked for the wider context",
                    );
                    self.say(queue, &payload);
                }
            });
            if !self.said.is_empty() {
                ui.add_space(theme::space::XS);
                ui.label(theme::caption(&self.said));
            }
        });
        opened
    }

    /// Queue one ontology request and put the answer on the page.
    fn say(&mut self, queue: &Path, payload: &str) {
        match crate::requests::push_to(queue, "ontology", payload) {
            Ok(id) => {
                self.said = format!(
                    "Queued for the agent (request #{id}). It decides what to read and what \
                     to assert; nothing happens until it runs."
                );
            }
            Err(sentence) => self.said = sentence,
        }
    }

    /// The `build` action, from a column that has no claim to name.
    fn request(&mut self, queue: &Path, task: &str, subject: &str, claim: i64) {
        let payload =
            crate::requests::ontology_payload(task, subject, claim, "the page offered it");
        self.say(queue, &payload);
    }
}
