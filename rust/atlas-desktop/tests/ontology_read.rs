//! The window reads what the agent writes, through the same crate.
//!
//! The two halves of the knowledge layer meet here: `atlas_store` builds the archive
//! the agent has, `atlas_ontology` files a claim with its evidence, and the window's
//! own read path ([`atlas_desktop::data::Archive::knowledge`]) draws it. A bug in
//! either half's idea of a claim — a column renamed, a literal stored as `NULL`, an
//! evidence join that loses the article — fails this file rather than the page.

use std::path::{Path, PathBuf};

use atlas_desktop::data::Archive;
use atlas_ontology::write::Target;

/// A temporary directory this test owns and removes.
struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp() -> Temp {
    // Unique per call, not just per process: the tests run on parallel threads and the
    // wall clock's granularity can hand two of them the same nanosecond stamp, which
    // would make them share one archive and collide on the seed's fixed ids.
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let unique = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "atlas-ontology-read-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|span| span.as_nanos())
            .unwrap_or(0),
        unique
    ));
    std::fs::create_dir_all(&path).expect("temp dir");
    Temp(path)
}

/// The archive the agent would have written, at `path`.
fn seed(path: &Path) {
    let store = atlas_store::Store::open(path).expect("open the archive");
    store.init().expect("the schema");
    store
        .exec(
            "INSERT INTO entities(id, name, type, count) VALUES \
             (1,'Nvidia','Organization',2),(2,'Jensen Huang','Person',1), \
             (3,'China','LOC',3)",
            &[],
        )
        .expect("entities");
    store
        .exec(
            "INSERT INTO articles(id, url, title, publisher, published, relevant) VALUES \
             (7,'https://example.com/a','Nvidia ships','Example','2026-11-20T10:00:00Z',1)",
            &[],
        )
        .expect("article");
    store
        .in_transaction(|conn| {
            atlas_ontology::write::seed(conn)
                .map_err(|error| atlas_store::StoreError::new(error.to_string()))?;
            atlas_ontology::write::define_predicate(
                conn,
                "works_for",
                Some("employs"),
                Some("person"),
                Some("organization"),
                "someone is employed by an organization",
                "model",
            )
            .map_err(|error| atlas_store::StoreError::new(error.to_string()))?;
            atlas_ontology::write::assert(
                conn,
                "Jensen Huang",
                "works_for",
                Target::Entity("Nvidia"),
                0.8,
                Some(7),
                "Jensen Huang leads Nvidia.",
                "model",
            )
            .map_err(|error| atlas_store::StoreError::new(error.to_string()))?;
            Ok(())
        })
        .expect("seed and assert");
}

#[test]
fn the_window_reads_the_types_the_predicates_and_the_claim() {
    let dir = temp();
    let path = dir.0.join("atlas.db");
    seed(&path);

    let archive = Archive::open(&path).expect("the window opens the archive read-only");
    let knowledge = archive.knowledge();
    assert!(knowledge.note.is_empty(), "{}", knowledge.note);
    assert_eq!(knowledge.stats.types, 3, "organization, person and loc");
    assert_eq!(knowledge.stats.predicates, 4, "three seeds plus works_for");
    assert_eq!(knowledge.stats.claims, 1);
    assert_eq!(knowledge.claims.len(), 1);

    let claim = &knowledge.claims[0];
    assert_eq!(claim.subject.name, "Jensen Huang");
    assert_eq!(claim.predicate, "works_for");
    assert_eq!(claim.object.as_ref().expect("an entity object").name, "Nvidia");
    assert_eq!(claim.evidence, 1);
    assert_eq!(claim.status, "proposed");
    assert!((claim.confidence - 0.8).abs() < 1e-9);

    let types = archive.knowledge().types;
    assert!(
        types.iter().any(|entry| entry.name == "person" && entry.entities == 1),
        "the type the model wrote is in the registry"
    );
}

#[test]
fn the_evidence_is_the_story_the_claim_rests_on() {
    let dir = temp();
    let path = dir.0.join("atlas.db");
    seed(&path);
    let archive = Archive::open(&path).expect("open");
    let knowledge = archive.knowledge();
    let claim = &knowledge.claims[0];
    let evidence = archive.claim_evidence(claim.id);
    assert_eq!(evidence.len(), 1);
    assert_eq!(evidence[0].article_id, 7);
    assert_eq!(evidence[0].title, "Nvidia ships");
    assert_eq!(evidence[0].publisher, "Example");
    assert_eq!(evidence[0].quote, "Jensen Huang leads Nvidia.");
}

#[test]
fn a_window_before_the_agents_first_pass_says_so_instead_of_failing() {
    let dir = temp();
    let path = dir.0.join("atlas.db");
    // An archive with the old shape: articles and entities, no `onto_` tables. The
    // window cannot create them (it is read-only), so the page gets a note and no
    // failed read in the status row.
    let conn = rusqlite::Connection::open(&path).expect("old archive");
    conn.execute_batch(
        "CREATE TABLE articles(id INTEGER PRIMARY KEY, title TEXT); \
         CREATE TABLE entities(id INTEGER PRIMARY KEY, name TEXT, type TEXT);",
    )
    .expect("old schema");
    drop(conn);

    let archive = Archive::open(&path).expect("open");
    let knowledge = archive.knowledge();
    assert!(
        knowledge.note.contains("ontology starts"),
        "the note names the agent's next pass: {:?}",
        knowledge.note
    );
    assert_eq!(knowledge.stats.claims, 0);
    assert!(
        archive.last_error().is_none(),
        "a missing table is a fresh archive, not a failed read: {:?}",
        archive.last_error()
    );
}
