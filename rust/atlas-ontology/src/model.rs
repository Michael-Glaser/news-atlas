//! The shapes one ontology read hands back.
//!
//! Plain structs, not `serde` types: the window draws them, the agent formats
//! them into a tool result, and neither needs to serialize a claim as JSON. The
//! one place a tool result is built is `atlas-ingest`'s handler, which owns the
//! wording the model reads.

/// One named thing in the archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntityRef {
    pub id: i64,
    pub name: String,
    /// The model's own label (`Person`, `LOC`, …), as `entities.type` stores it.
    pub kind: String,
}

/// One entry of the type registry.
#[derive(Clone, Debug, PartialEq)]
pub struct TypeDef {
    pub name: String,
    pub parent: Option<String>,
    pub note: String,
    /// `seed`, `archive` or `model`: who put the name here.
    pub origin: String,
    pub created: String,
    /// Entities whose `entities.type` matches this name (case-insensitive).
    pub entities: i64,
    pub claims: i64,
}

/// One entry of the predicate registry.
#[derive(Clone, Debug, PartialEq)]
pub struct PredicateDef {
    pub name: String,
    pub inverse: Option<String>,
    /// The type the subject should have, when the definer said so.
    pub subject_type: Option<String>,
    /// The type the object should have, when the definer said so.
    pub object_type: Option<String>,
    pub note: String,
    pub origin: String,
    pub created: String,
    pub claims: i64,
}

/// One asserted relation, as stored.
#[derive(Clone, Debug, PartialEq)]
pub struct Claim {
    pub id: i64,
    pub subject: EntityRef,
    pub predicate: String,
    /// `None` when the claim points at a literal in [`Claim::object_text`].
    pub object: Option<EntityRef>,
    pub object_text: String,
    pub polarity: bool,
    pub confidence: f64,
    /// `proposed`, `accepted` or `rejected`.
    pub status: String,
    /// `model`, `graph` or whoever asserted it.
    pub asserted_by: String,
    pub first_seen: String,
    pub last_seen: String,
    /// How many articles are filed as evidence.
    pub evidence: i64,
}

/// Which end of a claim the entity being asked about sits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// The entity is the subject: it does the predicate.
    Outgoing,
    /// The entity is the object: the predicate is done to it.
    Incoming,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::Outgoing => "outgoing",
            Direction::Incoming => "incoming",
        }
    }
}

/// A claim plus the side the queried entity was on.
#[derive(Clone, Debug, PartialEq)]
pub struct Related {
    pub claim: Claim,
    pub direction: Direction,
}

/// One article that supports a claim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    pub article_id: i64,
    pub title: String,
    pub publisher: String,
    pub published: String,
    pub quote: String,
}

/// What one claim search may filter by. Every field is optional; the empty
/// filter is "the newest claims".
#[derive(Clone, Debug, Default)]
pub struct Filter {
    /// Entity name on the subject side.
    pub subject: Option<String>,
    /// Predicate name; `None` is every predicate.
    pub predicate: Option<String>,
    /// Entity name on the object side.
    pub object: Option<String>,
    /// Free text over both entity names, the predicate and a literal.
    pub query: Option<String>,
    /// `proposed`, `accepted` or `rejected`.
    pub status: Option<String>,
    /// Only claims with this article as evidence.
    pub article: Option<i64>,
    pub limit: usize,
}

/// The counts the Ontology page and `ontology_schema` quote.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub types: i64,
    pub predicates: i64,
    pub claims: i64,
    pub proposed: i64,
    pub accepted: i64,
    pub rejected: i64,
    /// Entities that appear in at least one claim.
    pub entities: i64,
    pub evidence: i64,
    /// The newest `last_seen`, or empty when nothing has been asserted.
    pub newest: String,
}

/// One step of a [`Path`].
#[derive(Clone, Debug, PartialEq)]
pub struct Hop {
    pub from: EntityRef,
    pub predicate: String,
    pub to: EntityRef,
    pub claim_id: i64,
    pub confidence: f64,
}

/// The shortest chain of claims between two entities.
#[derive(Clone, Debug, PartialEq)]
pub struct Path {
    pub nodes: Vec<EntityRef>,
    pub hops: Vec<Hop>,
}

/// What [`crate::write::seed`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SeedReport {
    pub types_added: usize,
    pub types_kept: usize,
    pub predicates_added: usize,
    pub predicates_kept: usize,
}
