//! Every write the ontology accepts, on a caller's connection.
//!
//! The agent calls these inside `Store::in_transaction`, so a claim and its
//! evidence commit together; a test calls them on an in-memory archive. Nothing
//! here opens a file, starts a thread or calls a model.

use rusqlite::Connection;

use crate::names;
use crate::{Error, Result, MAX_NAME};

/// What a claim points at: another entity, or a value.
#[derive(Clone, Copy, Debug)]
pub enum Target<'a> {
    Entity(&'a str),
    /// A date, a number, a role — stored in `object_text`.
    Text(&'a str),
}

/// What one assertion did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asserted {
    pub claim_id: i64,
    /// `true` when this call filed a new claim; `false` when it strengthened one.
    pub created: bool,
    /// Non-fatal observations, e.g. a subject whose type is not the predicate's domain.
    pub notes: Vec<String>,
}

/// The wall clock, in the archive's own timestamp shape.
fn now(conn: &Connection) -> Result<String> {
    conn.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%SZ','now')", [], |row| {
        row.get(0)
    })
    .map_err(Error::Db)
}

/// Define a type, or sharpen the note of one that exists.
///
/// `parent` must already be in the registry: a hierarchy whose second level is
/// missing is worse than no hierarchy.
pub fn define_type(
    conn: &Connection,
    name: &str,
    parent: Option<&str>,
    note: &str,
    origin: &str,
) -> Result<crate::TypeDef> {
    let name = names::require(name, "type")?;
    let parent = match parent.map(str::trim).filter(|p| !p.is_empty()) {
        Some(raw) => {
            let key = names::require(raw, "parent type")?;
            let exists: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM onto_types WHERE name = ?1)",
                    rusqlite::params![key],
                    |row| row.get(0),
                )
                .map_err(Error::Db)?;
            if !exists {
                return Err(Error::Invalid(format!(
                    "the parent type {key:?} is not in the ontology; define it first"
                )));
            }
            Some(key)
        }
        None => None,
    };
    let note = names::literal(note, 400);
    let origin = names::key(origin).unwrap_or_else(|| "model".to_string());
    conn.execute(
        "INSERT INTO onto_types(name, parent, note, origin, created) VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT(name) DO UPDATE SET parent = coalesce(excluded.parent, onto_types.parent), \
         note = CASE WHEN excluded.note <> '' THEN excluded.note ELSE onto_types.note END",
        rusqlite::params![name, parent, note, origin, now(conn)?],
    )
    .map_err(Error::Db)?;
    Ok(crate::read::types(conn)?
        .into_iter()
        .find(|entry| entry.name == name)
        .expect("the row was just written"))
}

/// Define a predicate, or sharpen the note of one that exists.
pub fn define_predicate(
    conn: &Connection,
    name: &str,
    inverse: Option<&str>,
    subject_type: Option<&str>,
    object_type: Option<&str>,
    note: &str,
    origin: &str,
) -> Result<crate::PredicateDef> {
    let name = names::require(name, "predicate")?;
    let inverse = inverse.and_then(names::key);
    let type_of = |raw: Option<&str>, side: &str| -> Result<Option<String>> {
        let Some(raw) = raw.map(str::trim).filter(|t| !t.is_empty()) else {
            return Ok(None);
        };
        let key = names::require(raw, "type")?;
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM onto_types WHERE name = ?1)",
                rusqlite::params![key],
                |row| row.get(0),
            )
            .map_err(Error::Db)?;
        if !exists {
            return Err(Error::Invalid(format!(
                "the {side} type {key:?} is not in the ontology; define it first"
            )));
        }
        Ok(Some(key))
    };
    let subject_type = type_of(subject_type, "subject")?;
    let object_type = type_of(object_type, "object")?;
    let note = names::literal(note, 400);
    let origin = names::key(origin).unwrap_or_else(|| "model".to_string());
    conn.execute(
        "INSERT INTO onto_predicates(name, inverse, subject_type, object_type, note, origin, created) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
         ON CONFLICT(name) DO UPDATE SET inverse = coalesce(excluded.inverse, onto_predicates.inverse), \
         subject_type = coalesce(excluded.subject_type, onto_predicates.subject_type), \
         object_type = coalesce(excluded.object_type, onto_predicates.object_type), \
         note = CASE WHEN excluded.note <> '' THEN excluded.note ELSE onto_predicates.note END",
        rusqlite::params![name, inverse, subject_type, object_type, note, origin, now(conn)?],
    )
    .map_err(Error::Db)?;
    Ok(crate::read::predicates(conn)?
        .into_iter()
        .find(|entry| entry.name == name)
        .expect("the row was just written"))
}

/// Start the registry from what the archive already knows.
///
/// Types come from `entities.type` — the labels the model wrote while reading —
/// never from a list in this file. The three predicates are structural, not news
/// vocabulary: `related_to` is the honest fallback when no sharper relation is
/// known, `part_of` and `same_as` are the two relations a hierarchy needs. The
/// model adds every other predicate it uses.
pub fn seed(conn: &Connection) -> Result<crate::SeedReport> {
    let mut report = crate::SeedReport::default();
    {
        let mut statement = conn.prepare(
            "SELECT type, count(*) FROM entities WHERE coalesce(type,'') <> '' \
             GROUP BY type ORDER BY count(*) DESC, type",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut archive_types: Vec<(String, i64)> = Vec::new();
        for row in rows {
            archive_types.push(row?);
        }
        for (raw, count) in archive_types {
            let Some(key) = names::key(&raw) else {
                continue;
            };
            let exists: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM onto_types WHERE name = ?1)",
                    rusqlite::params![key],
                    |row| row.get(0),
                )
                .map_err(Error::Db)?;
            if exists {
                report.types_kept += 1;
                continue;
            }
            define_type(
                conn,
                &key,
                None,
                &format!("{count} entities the model typed {raw}"),
                "archive",
            )?;
            report.types_added += 1;
        }
    }
    for (name, inverse, note) in [
        (
            "related_to",
            "related_to",
            "any connection that no sharper predicate names",
        ),
        ("part_of", "has_part", "one thing is a part of another"),
        ("same_as", "same_as", "two spellings or records are the same thing"),
    ] {
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM onto_predicates WHERE name = ?1)",
                rusqlite::params![name],
                |row| row.get(0),
            )
            .map_err(Error::Db)?;
        if exists {
            report.predicates_kept += 1;
            continue;
        }
        define_predicate(conn, name, Some(inverse), None, None, note, "seed")?;
        report.predicates_added += 1;
    }
    Ok(report)
}

/// File one relation, with its evidence.
///
/// The claim is `proposed`; [`review`] is how a caller moves it. A second
/// assertion of the same statement raises the confidence (never lowers it) and
/// adds the article if it is new.
pub fn assert(
    conn: &Connection,
    subject: &str,
    predicate: &str,
    target: Target<'_>,
    confidence: f64,
    article: Option<i64>,
    quote: &str,
    asserted_by: &str,
) -> Result<Asserted> {
    let subject_ref = crate::read::resolve(conn, subject)?
        .ok_or_else(|| Error::UnknownEntity(subject.to_string()))?;
    let predicate = names::require(predicate, "predicate")?;
    let known: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM onto_predicates WHERE name = ?1)",
            rusqlite::params![predicate],
            |row| row.get(0),
        )
        .map_err(Error::Db)?;
    if !known {
        let mut statement = conn.prepare("SELECT name FROM onto_predicates ORDER BY name")?;
        let names: Vec<String> = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .filter_map(std::result::Result::ok)
            .collect();
        return Err(Error::UnknownPredicate(format!(
            "{predicate} (the ontology holds: {})",
            names.join(", ")
        )));
    }
    if !confidence.is_finite() {
        return Err(Error::Invalid(
            "confidence must be a finite number between 0.05 and 0.99".to_string(),
        ));
    }
    let confidence = confidence.clamp(0.05, 0.99);
    let (object, object_text) = match target {
        Target::Entity(name) => {
            let object = crate::read::resolve(conn, name)?
                .ok_or_else(|| Error::UnknownEntity(name.to_string()))?;
            if object.id == subject_ref.id {
                return Err(Error::Invalid(
                    "a claim cannot relate an entity to itself".to_string(),
                ));
            }
            (object.id, String::new())
        }
        Target::Text(value) => {
            let value = names::literal(value, MAX_NAME * 4);
            if value.is_empty() {
                return Err(Error::Invalid(
                    "a literal claim needs a non-empty value".to_string(),
                ));
            }
            (0, value)
        }
    };
    if let Some(article) = article {
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM articles WHERE id = ?1)",
                rusqlite::params![article],
                |row| row.get(0),
            )
            .map_err(Error::Db)?;
        if !exists {
            return Err(Error::Invalid(format!(
                "article #{article} is not in the archive, so it cannot be the evidence for a claim"
            )));
        }
    }
    let mut notes = Vec::new();
    // Domain and range are hints, not gates: the archive's own types are noisy
    // (`LOC` beside `place`), and refusing a true relation because a label differs
    // would make the registry a censor. The note travels to the model, which can
    // fix the type with `ontology_define_type`.
    if let Ok(Some(rule)) = predicate_rules(conn, &predicate) {
        if let Some(expected) = rule.0 {
            if !subject_ref.kind.eq_ignore_ascii_case(&expected) {
                notes.push(format!(
                    "the subject is typed {:?}, and {predicate} expects {expected:?}",
                    subject_ref.kind
                ));
            }
        }
        if let (Some(expected), false) = (rule.1, object == 0) {
            let kind: Option<String> = conn
                .query_row(
                    "SELECT nullif(type,'') FROM entities WHERE id = ?1",
                    rusqlite::params![object],
                    |row| row.get(0),
                )
                .map_err(Error::Db)?;
            let kind = kind.unwrap_or_default();
            if !kind.eq_ignore_ascii_case(&expected) {
                notes.push(format!(
                    "the object is typed {kind:?}, and {predicate} expects {expected:?}"
                ));
            }
        }
    }
    let now = now(conn)?;
    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM onto_claims WHERE subject = ?1 AND predicate = ?2 AND object = ?3 \
             AND object_text = ?4",
            rusqlite::params![subject_ref.id, predicate, object, object_text],
            |row| row.get(0),
        )
        .optional()?;
    let (claim_id, created) = match existing {
        Some(id) => {
            conn.execute(
                "UPDATE onto_claims SET last_seen = ?2, \
                 confidence = max(confidence, ?3) WHERE id = ?1",
                rusqlite::params![id, now, confidence],
            )
            .map_err(Error::Db)?;
            (id, false)
        }
        None => {
            let asserted_by = names::key(asserted_by).unwrap_or_else(|| "model".to_string());
            conn.execute(
                "INSERT INTO onto_claims(subject, predicate, object, object_text, polarity, \
                 confidence, status, asserted_by, first_seen, last_seen) \
                 VALUES (?1, ?2, ?3, ?4, 1, ?5, 'proposed', ?6, ?7, ?7)",
                rusqlite::params![subject_ref.id, predicate, object, object_text, confidence, asserted_by, now],
            )
            .map_err(Error::Db)?;
            (conn.last_insert_rowid(), true)
        }
    };
    if let Some(article) = article {
        conn.execute(
            "INSERT INTO onto_evidence(claim_id, article_id, quote, added) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(claim_id, article_id) DO UPDATE SET \
             quote = CASE WHEN excluded.quote <> '' THEN excluded.quote ELSE onto_evidence.quote END",
            rusqlite::params![claim_id, article, names::quote(quote), now],
        )
        .map_err(Error::Db)?;
    }
    Ok(Asserted {
        claim_id,
        created,
        notes,
    })
}

/// Move one claim's status. `proposed`, `accepted` or `rejected`; nothing else.
pub fn review(conn: &Connection, claim_id: i64, status: &str) -> Result<()> {
    let status = status.trim().to_ascii_lowercase();
    if !matches!(status.as_str(), "proposed" | "accepted" | "rejected") {
        return Err(Error::Invalid(format!(
            "status must be proposed, accepted or rejected, got {status:?}"
        )));
    }
    let changed = conn
        .execute(
            "UPDATE onto_claims SET status = ?2 WHERE id = ?1",
            rusqlite::params![claim_id, status],
        )
        .map_err(Error::Db)?;
    if changed == 0 {
        return Err(Error::UnknownClaim(claim_id));
    }
    Ok(())
}

/// The optional `(subject_type, object_type)` a predicate declares.
fn predicate_rules(
    conn: &Connection,
    predicate: &str,
) -> Result<Option<(Option<String>, Option<String>)>> {
    let mut statement = conn.prepare(
        "SELECT nullif(subject_type,''), nullif(object_type,'') FROM onto_predicates WHERE name = ?1",
    )?;
    let mut rows = statement.query(rusqlite::params![predicate])?;
    match rows.next()? {
        Some(row) => Ok(Some((row.get(0)?, row.get(1)?))),
        None => Ok(None),
    }
}

/// `rusqlite`'s `optional`, without adding a trait import at every call site.
trait OptionalRow<T> {
    fn optional(self) -> rusqlite::Result<Option<T>>;
}

impl<T> OptionalRow<T> for rusqlite::Result<T> {
    fn optional(self) -> rusqlite::Result<Option<T>> {
        match self {
            Ok(value) => Ok(Some(value)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(error) => Err(error),
        }
    }
}
