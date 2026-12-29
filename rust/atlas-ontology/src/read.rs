//! Every SELECT in the ontology, over one connection.
//!
//! Reads take `&Connection`, never a `Store`: the window opens the archive
//! `READ_ONLY` + `query_only` and hands that connection in, and the agent hands in
//! the connection inside its write transaction. One statement set, two postures —
//! a second read path for the window is how the two would start to disagree about
//! what a claim is.

use std::collections::{HashMap, VecDeque};

use rusqlite::types::Value;
use rusqlite::Connection;

use crate::model::{
    Claim, Direction, EntityRef, Evidence, Filter, Hop, Path, PredicateDef, Related, Stats, TypeDef,
};
use crate::{names, Error, Result, MAX_ROWS};

/// The four entity columns a claim query reads, twice: subject and object.
const CLAIM_COLUMNS: &str = "c.id, c.predicate, coalesce(c.object_text,''), c.polarity, \
     c.confidence, c.status, c.asserted_by, coalesce(c.first_seen,''), coalesce(c.last_seen,''), \
     (SELECT count(*) FROM onto_evidence ev WHERE ev.claim_id = c.id), \
     s.id, s.name, coalesce(s.type,''), \
     o.id, o.name, coalesce(o.type,'')";

const CLAIM_JOINS: &str = "FROM onto_claims c \
     JOIN entities s ON s.id = c.subject \
     LEFT JOIN entities o ON o.id = c.object AND c.object <> 0";

/// One entity by name: exact spelling first, then an alias, both case-insensitive.
pub fn resolve(conn: &Connection, name: &str) -> Result<Option<EntityRef>> {
    let Some(name) = names::entity(name) else {
        return Ok(None);
    };
    let direct = conn.query_row(
        "SELECT id, name, coalesce(type,'') FROM entities WHERE name = ?1 COLLATE NOCASE LIMIT 1",
        rusqlite::params![name],
        entity_row,
    );
    match direct {
        Ok(entity) => Ok(Some(entity)),
        Err(rusqlite::Error::QueryReturnedNoRows) => {
            let alias = conn.query_row(
                "SELECT e.id, e.name, coalesce(e.type,'') FROM entity_alias a \
                 JOIN entities e ON e.id = a.entity_id \
                 WHERE a.alias = ?1 COLLATE NOCASE LIMIT 1",
                rusqlite::params![name],
                entity_row,
            );
            match alias {
                Ok(entity) => Ok(Some(entity)),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                Err(error) => Err(Error::Db(error)),
            }
        }
        Err(error) => Err(Error::Db(error)),
    }
}

fn entity_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EntityRef> {
    Ok(EntityRef {
        id: row.get(0)?,
        name: row.get(1)?,
        kind: row.get(2)?,
    })
}

/// The type registry, with how many entities and claims carry each name.
pub fn types(conn: &Connection) -> Result<Vec<TypeDef>> {
    let mut statement = conn.prepare(
        "SELECT t.name, nullif(t.parent,''), coalesce(t.note,''), coalesce(t.origin,'model'), \
                coalesce(t.created,''), \
                (SELECT count(*) FROM entities e WHERE lower(coalesce(e.type,'')) = lower(t.name)), \
                (SELECT count(*) FROM onto_claims c JOIN entities s ON s.id = c.subject \
                  WHERE lower(coalesce(s.type,'')) = lower(t.name)) \
         FROM onto_types t ORDER BY t.name",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(TypeDef {
            name: row.get(0)?,
            parent: row.get(1)?,
            note: row.get(2)?,
            origin: row.get(3)?,
            created: row.get(4)?,
            entities: row.get(5)?,
            claims: row.get(6)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// The predicate registry, most-used first.
pub fn predicates(conn: &Connection) -> Result<Vec<PredicateDef>> {
    let mut statement = conn.prepare(
        "SELECT p.name, nullif(p.inverse,''), nullif(p.subject_type,''), nullif(p.object_type,''), \
                coalesce(p.note,''), coalesce(p.origin,'model'), coalesce(p.created,''), \
                (SELECT count(*) FROM onto_claims c WHERE c.predicate = p.name) \
         FROM onto_predicates p \
         ORDER BY 8 DESC, p.name",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(PredicateDef {
            name: row.get(0)?,
            inverse: row.get(1)?,
            subject_type: row.get(2)?,
            object_type: row.get(3)?,
            note: row.get(4)?,
            origin: row.get(5)?,
            created: row.get(6)?,
            claims: row.get(7)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// One claim by id, or `None`.
pub fn claim(conn: &Connection, id: i64) -> Result<Option<Claim>> {
    let sql = format!("SELECT {CLAIM_COLUMNS} {CLAIM_JOINS} WHERE c.id = ?1");
    let mut statement = conn.prepare(&sql)?;
    let mut rows = statement.query(rusqlite::params![id])?;
    match rows.next()? {
        Some(row) => Ok(Some(claim_row(row)?)),
        None => Ok(None),
    }
}

/// Claims matching a filter, newest first, at most [`MAX_ROWS`].
pub fn claims(conn: &Connection, filter: &Filter) -> Result<Vec<Claim>> {
    let mut values: Vec<Value> = Vec::new();
    let mut where_clause: Vec<&str> = Vec::new();
    if let Some(subject) = filter.subject.as_deref().and_then(names::entity) {
        where_clause.push("s.name = ? COLLATE NOCASE");
        values.push(Value::Text(subject));
    }
    if let Some(object) = filter.object.as_deref().and_then(names::entity) {
        where_clause.push("o.name = ? COLLATE NOCASE");
        values.push(Value::Text(object));
    }
    if let Some(predicate) = filter.predicate.as_deref().and_then(names::key) {
        where_clause.push("c.predicate = ?");
        values.push(Value::Text(predicate));
    }
    if let Some(status) = filter.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        where_clause.push("c.status = ?");
        values.push(Value::Text(status.to_string()));
    }
    if let Some(article) = filter.article {
        where_clause.push(
            "EXISTS (SELECT 1 FROM onto_evidence ev WHERE ev.claim_id = c.id AND ev.article_id = ?)",
        );
        values.push(Value::Integer(article));
    }
    if let Some(query) = filter.query.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        where_clause.push(
            "(s.name LIKE ? ESCAPE '\\' OR o.name LIKE ? ESCAPE '\\' \
             OR c.object_text LIKE ? ESCAPE '\\' OR c.predicate LIKE ? ESCAPE '\\')",
        );
        let pattern = like_pattern(query);
        for _ in 0..4 {
            values.push(Value::Text(pattern.clone()));
        }
    }
    let limit = filter.limit.clamp(1, MAX_ROWS) as i64;
    values.push(Value::Integer(limit));
    let mut sql = format!("SELECT {CLAIM_COLUMNS} {CLAIM_JOINS}");
    if !where_clause.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&where_clause.join(" AND "));
    }
    sql.push_str(" ORDER BY c.last_seen DESC, c.confidence DESC, c.id DESC LIMIT ?");

    let mut statement = conn.prepare(&sql)?;
    let rows = statement.query_map(rusqlite::params_from_iter(values), claim_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// The claims one entity takes part in, with the side it sits on.
pub fn related(
    conn: &Connection,
    entity: &str,
    predicate: Option<&str>,
    limit: usize,
) -> Result<Vec<Related>> {
    let Some(entity) = resolve(conn, entity)? else {
        return Err(Error::UnknownEntity(entity.to_string()));
    };
    let predicate = predicate.and_then(names::key);
    let mut values: Vec<Value> = vec![Value::Integer(entity.id), Value::Integer(entity.id)];
    let mut sql = format!(
        "SELECT {CLAIM_COLUMNS} {CLAIM_JOINS} \
         WHERE (c.subject = ? OR (c.object = ? AND c.object <> 0))"
    );
    if let Some(predicate) = predicate {
        sql.push_str(" AND c.predicate = ?");
        values.push(Value::Text(predicate));
    }
    sql.push_str(" ORDER BY c.confidence DESC, c.last_seen DESC, c.id DESC LIMIT ?");
    values.push(Value::Integer(limit.clamp(1, MAX_ROWS) as i64));

    let mut statement = conn.prepare(&sql)?;
    let rows = statement.query_map(rusqlite::params_from_iter(values), claim_row)?;
    let mut out = Vec::new();
    for row in rows {
        let claim = row?;
        let direction = if claim.subject.id == entity.id {
            Direction::Outgoing
        } else {
            Direction::Incoming
        };
        out.push(Related { claim, direction });
    }
    Ok(out)
}

/// The articles filed as evidence for one claim, newest first.
pub fn evidence(conn: &Connection, claim_id: i64) -> Result<Vec<Evidence>> {
    let mut statement = conn.prepare(
        "SELECT ev.article_id, coalesce(a.title,''), coalesce(a.publisher, s.name, ''), \
                coalesce(a.published,''), coalesce(ev.quote,'') \
         FROM onto_evidence ev \
         LEFT JOIN articles a ON a.id = ev.article_id \
         LEFT JOIN sources s ON s.id = a.source_id \
         WHERE ev.claim_id = ?1 \
         ORDER BY a.published DESC, ev.article_id DESC LIMIT 40",
    )?;
    let rows = statement.query_map(rusqlite::params![claim_id], |row| {
        Ok(Evidence {
            article_id: row.get(0)?,
            title: row.get(1)?,
            publisher: row.get(2)?,
            published: row.get(3)?,
            quote: row.get(4)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// The counts the Ontology page opens with.
pub fn stats(conn: &Connection) -> Result<Stats> {
    conn.query_row(
        "SELECT (SELECT count(*) FROM onto_types), \
                (SELECT count(*) FROM onto_predicates), \
                (SELECT count(*) FROM onto_claims), \
                (SELECT count(*) FROM onto_claims WHERE status = 'proposed'), \
                (SELECT count(*) FROM onto_claims WHERE status = 'accepted'), \
                (SELECT count(*) FROM onto_claims WHERE status = 'rejected'), \
                (SELECT count(*) FROM entities e WHERE EXISTS \
                   (SELECT 1 FROM onto_claims c WHERE c.subject = e.id OR c.object = e.id)), \
                (SELECT count(*) FROM onto_evidence), \
                (SELECT coalesce(max(last_seen),'') FROM onto_claims)",
        [],
        |row| {
            Ok(Stats {
                types: row.get(0)?,
                predicates: row.get(1)?,
                claims: row.get(2)?,
                proposed: row.get(3)?,
                accepted: row.get(4)?,
                rejected: row.get(5)?,
                entities: row.get(6)?,
                evidence: row.get(7)?,
                newest: row.get(8)?,
            })
        },
    )
    .map_err(Error::Db)
}

/// The shortest chain of claims between two entities, up to `max_hops`.
///
/// Undirected: a chain that reads `A part_of B` and answers "why is B connected to
/// A" is the same relation walked the other way, and the [`Hop`] keeps the
/// direction the claim was stored in. Literal claims are not edges — a date does
/// not connect two entities.
pub fn path(conn: &Connection, from: &str, to: &str, max_hops: usize) -> Result<Option<Path>> {
    let Some(start) = resolve(conn, from)? else {
        return Err(Error::UnknownEntity(from.to_string()));
    };
    let Some(goal) = resolve(conn, to)? else {
        return Err(Error::UnknownEntity(to.to_string()));
    };
    if start.id == goal.id {
        return Ok(Some(Path {
            nodes: vec![start],
            hops: Vec::new(),
        }));
    }
    let max_hops = max_hops.clamp(1, 5);
    struct Parent {
        index: usize,
        predicate: String,
        claim_id: i64,
        confidence: f64,
    }
    let mut nodes: Vec<EntityRef> = vec![start.clone()];
    let mut parent: HashMap<i64, Option<Parent>> = HashMap::new();
    parent.insert(start.id, None);
    let mut depth: HashMap<i64, usize> = HashMap::new();
    depth.insert(start.id, 0);
    let mut queue: VecDeque<usize> = VecDeque::new();
    queue.push_back(0);
    while let Some(index) = queue.pop_front() {
        let current = nodes[index].clone();
        let here = depth.get(&current.id).copied().unwrap_or(0);
        if here >= max_hops {
            continue;
        }
        for (other, predicate, claim_id, confidence) in neighbours(conn, current.id, 16)? {
            if parent.contains_key(&other.id) {
                continue;
            }
            let next = nodes.len();
            nodes.push(other.clone());
            parent.insert(
                other.id,
                Some(Parent {
                    index,
                    predicate,
                    claim_id,
                    confidence,
                }),
            );
            depth.insert(other.id, here + 1);
            if other.id == goal.id {
                let mut chain = vec![next];
                let mut at = next;
                while let Some(Some(step)) = parent.get(&nodes[at].id) {
                    at = step.index;
                    chain.push(at);
                }
                chain.reverse();
                let mut hops = Vec::new();
                for pair in chain.windows(2) {
                    let step = parent
                        .get(&nodes[pair[1]].id)
                        .and_then(Option::as_ref)
                        .expect("every node but the start has a parent");
                    hops.push(Hop {
                        from: nodes[pair[0]].clone(),
                        predicate: step.predicate.clone(),
                        to: nodes[pair[1]].clone(),
                        claim_id: step.claim_id,
                        confidence: step.confidence,
                    });
                }
                return Ok(Some(Path {
                    nodes: chain.into_iter().map(|i| nodes[i].clone()).collect(),
                    hops,
                }));
            }
            queue.push_back(next);
        }
    }
    Ok(None)
}

/// One entity's entity-to-entity claims, as undirected neighbours.
fn neighbours(
    conn: &Connection,
    entity_id: i64,
    limit: usize,
) -> Result<Vec<(EntityRef, String, i64, f64)>> {
    let mut statement = conn.prepare(
        "SELECT c.id, c.predicate, c.confidence, \
                s.id, s.name, coalesce(s.type,''), o.id, o.name, coalesce(o.type,'') \
         FROM onto_claims c \
         JOIN entities s ON s.id = c.subject \
         JOIN entities o ON o.id = c.object \
         WHERE c.object <> 0 AND (c.subject = ?1 OR c.object = ?1) \
         ORDER BY c.confidence DESC, c.id DESC LIMIT ?2",
    )?;
    let rows = statement.query_map(rusqlite::params![entity_id, limit as i64], |row| {
        let subject = EntityRef {
            id: row.get(3)?,
            name: row.get(4)?,
            kind: row.get(5)?,
        };
        let object = EntityRef {
            id: row.get(6)?,
            name: row.get(7)?,
            kind: row.get(8)?,
        };
        let other = if subject.id == entity_id { object } else { subject };
        Ok((
            other,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(0)?,
            row.get::<_, f64>(2)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn claim_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Claim> {
    let object_id: Option<i64> = row.get(13)?;
    let object = match object_id {
        Some(id) => Some(EntityRef {
            id,
            name: row.get(14)?,
            kind: row.get(15)?,
        }),
        None => None,
    };
    Ok(Claim {
        id: row.get(0)?,
        predicate: row.get(1)?,
        object_text: row.get(2)?,
        polarity: row.get::<_, i64>(3)? != 0,
        confidence: row.get(4)?,
        status: row.get(5)?,
        asserted_by: row.get(6)?,
        first_seen: row.get(7)?,
        last_seen: row.get(8)?,
        evidence: row.get(9)?,
        subject: EntityRef {
            id: row.get(10)?,
            name: row.get(11)?,
            kind: row.get(12)?,
        },
        object,
    })
}

fn like_pattern(text: &str) -> String {
    let escaped = text
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}
