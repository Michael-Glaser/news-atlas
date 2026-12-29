//! The ontology against a real archive shape.
//!
//! Every test builds the schema through `atlas_store::Store::init`, not through a
//! copy of the DDL: a table renamed in the store is a failing test here, which is
//! the point of the dev-dependency.

use rusqlite::Connection;

use crate::model::Direction;
use crate::write::Target;
use crate::{read, write, Error};

/// A store with the shipped schema, an empty ontology and a small archive.
fn archive() -> atlas_store::Store {
    let store = atlas_store::Store::open_memory().expect("memory store");
    store.init().expect("schema");
    store
        .exec(
            "INSERT INTO entities(id, name, type, count) VALUES \
             (1,'Nvidia','Organization',3),(2,'Jensen Huang','Person',2), \
             (3,'China','LOC',5),(4,'Taiwan','LOC',2)",
            &[],
        )
        .expect("entities");
    store
        .exec(
            "INSERT INTO articles(id, url, title, publisher, published, relevant) VALUES \
             (10,'https://example.com/a','Nvidia ships', 'Example', '2026-11-20T10:00:00Z', 1), \
             (11,'https://example.com/b','Chips and China', 'Other', '2026-11-21T10:00:00Z', 1)",
            &[],
        )
        .expect("articles");
    store
}

/// Run one ontology call inside the store's transaction.
fn with<T>(
    store: &atlas_store::Store,
    body: impl FnOnce(&Connection) -> crate::Result<T>,
) -> crate::Result<T> {
    // The store's transaction signature speaks `StoreError`; the ontology's own
    // error is kept beside it so a test can still tell `UnknownPredicate` from
    // `Invalid` after the rollback.
    let mut failure: Option<crate::Error> = None;
    let out = store.in_transaction(|conn| match body(conn) {
        Ok(value) => Ok(value),
        Err(error) => {
            failure = Some(error);
            Err(atlas_store::StoreError::new("the ontology call was refused"))
        }
    });
    match out {
        Ok(value) => Ok(value),
        Err(error) => Err(failure.unwrap_or_else(|| {
            crate::Error::Invalid(error.message().to_string())
        })),
    }
}

#[test]
fn seed_derives_the_types_from_the_archive_and_is_idempotent() {
    let store = archive();
    let first = with(&store, write::seed).expect("seed");
    assert_eq!(first.types_added, 3, "organization, person and loc");
    assert_eq!(first.predicates_added, 3);

    let types = with(&store, read::types).expect("types");
    let names: Vec<&str> = types.iter().map(|t| t.name.as_str()).collect();
    assert!(names.contains(&"organization"));
    assert!(names.contains(&"person"));
    assert!(names.contains(&"loc"));
    let organization = types.iter().find(|t| t.name == "organization").unwrap();
    assert_eq!(organization.entities, 1, "one entity carries the model's label");
    assert_eq!(organization.origin, "archive");

    let second = with(&store, write::seed).expect("second seed");
    assert_eq!(second.types_added, 0);
    assert_eq!(second.predicates_added, 0);
}

#[test]
fn a_claim_is_one_row_and_a_second_assertion_strengthens_it() {
    let store = archive();
    with(&store, write::seed).expect("seed");
    with(&store, |conn| {
        write::define_predicate(
            conn,
            "works_for",
            Some("employs"),
            Some("person"),
            Some("organization"),
            "someone is employed by an organization",
            "model",
        )
        .map(|_| ())
    })
    .expect("predicate");

    let first = with(&store, |conn| {
        write::assert(
            conn,
            "Jensen Huang",
            "works_for",
            Target::Entity("Nvidia"),
            0.6,
            Some(10),
            "Jensen Huang leads Nvidia.",
            "model",
        )
    })
    .expect("assert");
    assert!(first.created);
    assert!(first.notes.is_empty(), "person works_for organization is the declared domain");

    let again = with(&store, |conn| {
        write::assert(
            conn,
            "Jensen Huang",
            "works_for",
            Target::Entity("Nvidia"),
            0.9,
            Some(11),
            "",
            "model",
        )
    })
    .expect("second assert");
    assert!(!again.created, "the same statement is one row");
    assert_eq!(again.claim_id, first.claim_id);

    let claim = with(&store, |conn| read::claim(conn, first.claim_id))
        .expect("claim")
        .expect("claim exists");
    assert!((claim.confidence - 0.9).abs() < 1e-9, "confidence is raised, never lowered");
    assert_eq!(claim.evidence, 2, "the second article was added as evidence");
    assert_eq!(claim.status, "proposed");
    assert_eq!(claim.subject.name, "Jensen Huang");
    assert_eq!(claim.object.as_ref().unwrap().name, "Nvidia");
}

#[test]
fn an_unknown_predicate_is_refused_and_the_sentence_lists_the_registry() {
    let store = archive();
    with(&store, write::seed).expect("seed");
    let error = with(&store, |conn| {
        write::assert(
            conn,
            "Nvidia",
            "acquired",
            Target::Entity("China"),
            0.5,
            None,
            "",
            "model",
        )
    })
    .expect_err("no such predicate");
    match &error {
        Error::UnknownPredicate(sentence) => {
            assert!(sentence.contains("part_of"), "the answer names a real predicate: {sentence}");
            assert!(sentence.contains("related_to"));
        }
        other => panic!("expected UnknownPredicate, got {other}"),
    }
}

#[test]
fn a_self_claim_and_an_unknown_article_are_refused() {
    let store = archive();
    with(&store, write::seed).expect("seed");
    let self_claim = with(&store, |conn| {
        write::assert(conn, "China", "part_of", Target::Entity("China"), 0.5, None, "", "model")
    })
    .expect_err("an entity cannot be part of itself");
    assert!(matches!(self_claim, Error::Invalid(_)));

    let no_article = with(&store, |conn| {
        write::assert(
            conn,
            "China",
            "part_of",
            Target::Text("Asia"),
            0.5,
            Some(999),
            "",
            "model",
        )
    })
    .expect_err("an article that is not stored cannot be evidence");
    assert!(matches!(no_article, Error::Invalid(_)));
}

#[test]
fn a_literal_claim_is_one_row_and_reads_back() {
    let store = archive();
    with(&store, write::seed).expect("seed");
    with(&store, |conn| {
        write::define_predicate(conn, "founded_in", None, None, None, "", "model").map(|_| ())
    })
    .expect("predicate");
    let asserted = with(&store, |conn| {
        write::assert(
            conn,
            "Nvidia",
            "founded_in",
            Target::Text("1993"),
            0.8,
            Some(10),
            "founded in 1993",
            "model",
        )
    })
    .expect("literal claim");
    let claim = with(&store, |conn| read::claim(conn, asserted.claim_id))
        .expect("claim")
        .expect("exists");
    assert!(claim.object.is_none());
    assert_eq!(claim.object_text, "1993");
}

#[test]
fn related_reports_the_side_the_entity_sits_on() {
    let store = archive();
    with(&store, write::seed).expect("seed");
    with(&store, |conn| {
        write::assert(
            conn,
            "Jensen Huang",
            "related_to",
            Target::Entity("Nvidia"),
            0.7,
            None,
            "",
            "model",
        )
        .map(|_| ())
    })
    .expect("claim");

    let related = with(&store, |conn| read::related(conn, "Nvidia", None, 20)).expect("related");
    assert_eq!(related.len(), 1);
    assert_eq!(related[0].direction, Direction::Incoming);
    let related = with(&store, |conn| read::related(conn, "Jensen Huang", None, 20))
        .expect("related");
    assert_eq!(related[0].direction, Direction::Outgoing);
}

#[test]
fn a_path_walks_claims_in_both_directions() {
    let store = archive();
    with(&store, write::seed).expect("seed");
    with(&store, |conn| {
        write::assert(conn, "Taiwan", "part_of", Target::Entity("China"), 0.9, None, "", "model")?;
        write::assert(conn, "China", "part_of", Target::Entity("Nvidia"), 0.4, None, "", "model")?;
        Ok(())
    })
    .expect("claims");

    let there = with(&store, |conn| read::path(conn, "Taiwan", "Nvidia", 3))
        .expect("path")
        .expect("a chain exists");
    assert_eq!(there.hops.len(), 2);
    assert_eq!(there.nodes.first().unwrap().name, "Taiwan");
    assert_eq!(there.nodes.last().unwrap().name, "Nvidia");

    let back = with(&store, |conn| read::path(conn, "Nvidia", "Taiwan", 3))
        .expect("path")
        .expect("the same chain, walked the other way");
    assert_eq!(back.hops.len(), 2);
}

#[test]
fn evidence_joins_the_article_it_came_from() {
    let store = archive();
    with(&store, write::seed).expect("seed");
    let asserted = with(&store, |conn| {
        write::assert(
            conn,
            "Nvidia",
            "related_to",
            Target::Entity("China"),
            0.55,
            Some(11),
            "Nvidia sells into China.",
            "model",
        )
    })
    .expect("claim");
    let evidence = with(&store, |conn| read::evidence(conn, asserted.claim_id)).expect("evidence");
    assert_eq!(evidence.len(), 1);
    assert_eq!(evidence[0].article_id, 11);
    assert_eq!(evidence[0].title, "Chips and China");
    assert_eq!(evidence[0].publisher, "Other");
    assert_eq!(evidence[0].quote, "Nvidia sells into China.");
}

#[test]
fn claims_filter_by_subject_word_and_article() {
    let store = archive();
    with(&store, write::seed).expect("seed");
    with(&store, |conn| {
        write::assert(conn, "Nvidia", "related_to", Target::Entity("China"), 0.6, Some(10), "", "model")?;
        write::assert(conn, "Jensen Huang", "related_to", Target::Entity("Nvidia"), 0.8, Some(11), "", "model")?;
        Ok(())
    })
    .expect("claims");

    let by_subject = with(&store, |conn| {
        read::claims(
            conn,
            &crate::Filter {
                subject: Some("Nvidia".to_string()),
                limit: 10,
                ..Default::default()
            },
        )
    })
    .expect("filter");
    assert_eq!(by_subject.len(), 1);

    let by_word = with(&store, |conn| {
        read::claims(
            conn,
            &crate::Filter {
                query: Some("Jensen".to_string()),
                limit: 10,
                ..Default::default()
            },
        )
    })
    .expect("filter");
    assert_eq!(by_word.len(), 1);

    let by_article = with(&store, |conn| {
        read::claims(
            conn,
            &crate::Filter {
                article: Some(11),
                limit: 10,
                ..Default::default()
            },
        )
    })
    .expect("filter");
    assert_eq!(by_article.len(), 1);
    assert_eq!(by_article[0].subject.name, "Jensen Huang");
}

#[test]
fn review_refuses_a_status_the_page_cannot_draw() {
    let store = archive();
    with(&store, write::seed).expect("seed");
    let asserted = with(&store, |conn| {
        write::assert(conn, "China", "related_to", Target::Entity("Nvidia"), 0.5, None, "", "model")
    })
    .expect("claim");
    let refused = with(&store, |conn| write::review(conn, asserted.claim_id, "maybe"))
        .expect_err("not a status");
    assert!(matches!(refused, Error::Invalid(_)));
    with(&store, |conn| write::review(conn, asserted.claim_id, "accepted")).expect("accepted");
    let claim = with(&store, |conn| read::claim(conn, asserted.claim_id))
        .expect("claim")
        .expect("exists");
    assert_eq!(claim.status, "accepted");
}

#[test]
fn stats_count_the_registry_and_the_claims() {
    let store = archive();
    with(&store, write::seed).expect("seed");
    with(&store, |conn| {
        write::assert(conn, "China", "related_to", Target::Entity("Nvidia"), 0.5, Some(10), "", "model")?;
        Ok(())
    })
    .expect("claim");
    let stats = with(&store, read::stats).expect("stats");
    assert_eq!(stats.types, 3);
    assert_eq!(stats.predicates, 3);
    assert_eq!(stats.claims, 1);
    assert_eq!(stats.proposed, 1);
    assert_eq!(stats.entities, 2);
    assert_eq!(stats.evidence, 1);
    assert!(!stats.newest.is_empty());
}

#[test]
fn a_type_hierarchy_requires_its_parent() {
    let store = archive();
    let refused = with(&store, |conn| {
        write::define_type(conn, "startup", Some("company"), "", "model").map(|_| ())
    })
    .expect_err("company is not defined");
    assert!(matches!(refused, Error::Invalid(_)));
    with(&store, |conn| write::define_type(conn, "company", None, "", "model").map(|_| ()))
        .expect("parent");
    let child = with(&store, |conn| {
        write::define_type(conn, "startup", Some("company"), "young company", "model")
    })
    .expect("child");
    assert_eq!(child.parent.as_deref(), Some("company"));
}
