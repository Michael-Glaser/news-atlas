//! The ontology: what the archive knows, as types, predicates and claims.
//!
//! `edges` answers "these two names appeared in the same story". That is a
//! co-occurrence, not a statement. This crate is the layer above it: a **type** is
//! what a name is, a **predicate** is how two things are related, and a **claim**
//! is one relation asserted with a confidence, the article that supported it and
//! the sentence the model read. Together they let the reader ask *why* the app
//! believes something and let the model ask the archive a question it could not
//! ask a bag of weighted pairs: "which organizations are part of this industry,
//! and where was that reported?"
//!
//! # The rule this crate exists for
//!
//! The vocabulary belongs to the model, not to this file. Nothing here lists
//! people, publishers, industries or news words. [`write::seed`] derives the
//! starting types from the entity types the archive already holds (the model wrote
//! those when it read the articles), adds three *structural* predicates
//! (`related_to`, `part_of`, `same_as`, which say nothing about the world), and
//! from then on the model defines what it needs with [`write::define_type`] and
//! [`write::define_predicate`]. A second hard-coded vocabulary here would drift
//! from the model's and make the registry a decoration.
//!
//! # Where the guarantees live
//!
//! * **Every claim has provenance.** [`write::assert`] refuses an article id that
//!   is not in the archive, and [`read::evidence`] joins the stored quote back to
//!   the headline, publisher and date. A claim with no evidence row is still
//!   readable — the model asserted it without pointing at a story — but the count
//!   beside it says `0`, and the page draws that difference.
//! * **A predicate must exist.** Asserting `acquired` before anyone defined it is
//!   [`Error::UnknownPredicate`], not a new predicate invented by a typo. The
//!   sentence names the registry and the way to add one, which is what a model
//!   reads before it tries again.
//! * **The same statement is one row.** `(subject, predicate, object, object_text)`
//!   is UNIQUE; a second assertion raises the confidence and adds evidence to the
//!   same claim instead of filing a duplicate.
//! * **Literals have a place.** A date, a number or a role is an `object_text`
//!   with `object = 0`; a claim is either entity-to-entity or entity-to-value,
//!   never a half-filled row.
//!
//! # What this crate does not do
//!
//! It does not call the model, decide what is true, or write anything on its own.
//! Reads take a [`rusqlite::Connection`] — the window passes its read-only one —
//! and writes take the same connection inside a caller's transaction. It also
//! never decides that a claim is *accepted*: `status` is `proposed` until a
//! caller (the agent, after the model's review) says otherwise.

#![forbid(unsafe_code)]

pub mod model;
pub mod names;
pub mod read;
pub mod write;

#[cfg(test)]
mod tests;

pub use model::{
    Claim, Direction, EntityRef, Evidence, Filter, Hop, Path, PredicateDef, Related, SeedReport,
    Stats, TypeDef,
};

use std::fmt;

/// Why an ontology call did not happen.
///
/// One enum, because every caller shows the sentence to a model or a reader and
/// needs the difference between "the archive is gone" and "you asked for a
/// predicate nobody defined".
#[derive(Debug)]
pub enum Error {
    /// SQLite refused a statement.
    Db(rusqlite::Error),
    /// The caller's value cannot be a name, a predicate or a confidence.
    Invalid(String),
    /// No entity has this name (or alias).
    UnknownEntity(String),
    /// No predicate of this name is in the registry.
    UnknownPredicate(String),
    /// No claim has this id.
    UnknownClaim(i64),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Db(error) => write!(f, "the archive could not answer: {error}"),
            Error::Invalid(sentence) => f.write_str(sentence),
            Error::UnknownEntity(name) => write!(
                f,
                "no entity named {name:?} is in the archive; search the stories first, or use a \
                 name exactly as a stored entity spells it"
            ),
            Error::UnknownPredicate(name) => write!(
                f,
                "no predicate named {name:?} is in the ontology; define it first, or use one of \
                 the predicates the schema lists"
            ),
            Error::UnknownClaim(id) => write!(f, "no claim has id {id}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Error {
        Error::Db(error)
    }
}

/// The crate's result: an ontology answer or the one reason it is not there.
pub type Result<T> = std::result::Result<T, Error>;

/// The most rows one read returns: a page of claims, not the ontology.
pub const MAX_ROWS: usize = 200;

/// The most characters of a predicate, type or literal this crate stores.
pub const MAX_NAME: usize = 48;

/// The most characters of one evidence quote.
pub const MAX_QUOTE: usize = 400;
