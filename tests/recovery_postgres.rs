//! RUNTIME-11, INDEX-20: recovery in a disposable PostgreSQL database (see `core_postgres.rs`).
use code_atlas::{
    domain::{Node, SourceSpan},
    postgres::PostgresRepository,
    repository::Repository,
    worktree_graphs::WorktreeStore,
    worktree_store::PostgresWorktreeStore,
};
use serde_json::{json, Value};
use std::{
    ffi::{c_char, c_int, c_void, CString},
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[link(name = "pq")]
extern "C" {
    fn PQconnectdb(info: *const c_char) -> *mut c_void;
    fn PQexec(connection: *mut c_void, query: *const c_char) -> *mut c_void;
    fn PQresultStatus(result: *const c_void) -> c_int;
    fn PQclear(result: *mut c_void);
    fn PQfinish(connection: *mut c_void);
}

fn url() -> String {
    std::env::var("ATLAS_TEST_DATABASE_URL")
        .expect("set ATLAS_TEST_DATABASE_URL to a disposable database")
}

/// Acts on the database from outside of Atlas, as an administrator would.
fn admin(sql: &str) {
    let (info, query) = (CString::new(url()).unwrap(), CString::new(sql).unwrap());
    let status = unsafe {
        let connection = PQconnectdb(info.as_ptr());
        let result = PQexec(connection, query.as_ptr());
        let status = PQresultStatus(result);
        PQclear(result);
        PQfinish(connection);
        status
    };
    assert!(status == 1 || status == 2, "failed: {sql}");
}

fn drop_connections() {
    admin("SELECT pg_terminate_backend(pid, 5000) FROM pg_stat_activity WHERE datname=current_database() AND pid<>pg_backend_pid() AND backend_type='client backend'");
}

fn repository() -> PostgresRepository {
    let mut repository = PostgresRepository::connect(&url()).unwrap();
    repository.migrate().unwrap();
    repository
}

fn node(id: &str, name: &str) -> Node {
    Node {
        id: id.into(),
        kind: "method".into(),
        name: name.into(),
        qualified_name: name.into(),
        span: SourceSpan {
            path: "recovery.php".into(),
            start_line: 1,
            end_line: 1,
        },
        metadata: json!({}),
        trust: 1,
        revision: 1,
    }
}

#[test]
#[ignore = "requires ATLAS_TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
fn a_lost_connection_is_restored_by_the_next_request() {
    let mut repository = repository();
    repository.set_meta("recovery", "stored").unwrap();

    drop_connections();
    assert_eq!(
        repository.meta("recovery").unwrap().as_deref(),
        Some("stored")
    );

    drop_connections();
    repository.begin().unwrap();
    repository.set_meta("recovery", "again").unwrap();
    repository.commit().unwrap();
    assert_eq!(
        repository.meta("recovery").unwrap().as_deref(),
        Some("again")
    );
}

#[test]
#[ignore = "requires ATLAS_TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
fn a_connection_lost_inside_a_transaction_writes_nothing() {
    let mut repository = repository();
    repository.set_meta("recovery", "before").unwrap();

    repository.begin().unwrap();
    repository.set_meta("recovery", "lost").unwrap();
    drop_connections();
    repository.set_meta("other", "partial").unwrap_err();
    repository.set_meta("other", "partial").unwrap_err();
    repository.commit().unwrap_err();

    assert_eq!(
        repository.meta("recovery").unwrap().as_deref(),
        Some("before")
    );
    assert_eq!(repository.meta("other").unwrap(), None);
    repository.begin().unwrap();
    repository.rollback().unwrap();
}

#[test]
#[ignore = "requires ATLAS_TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
fn a_worktree_graph_never_falls_back_to_the_main_one() {
    let mut main = repository();
    main.put_node(&node("recovery-node", "main")).unwrap();
    let store = PostgresWorktreeStore::new(url());
    store.remove("recovery").unwrap();
    store.create("recovery").unwrap();
    let mut copy = store.open("recovery").unwrap();
    copy.put_node(&node("recovery-node", "copy")).unwrap();

    drop_connections();
    let found = copy.node("recovery-node").unwrap().unwrap();
    assert_eq!(found.name, "copy");

    store.remove("recovery").unwrap();
    drop_connections();
    for _ in 0..2 {
        copy.node("recovery-node").unwrap_err();
    }
}

struct Server {
    process: Child,
    address: String,
    _project: tempfile::TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Server {
    fn start() -> Self {
        let project = tempfile::tempdir().unwrap();
        fs::create_dir(project.path().join(".atlas")).unwrap();
        fs::write(
            project.path().join(".atlas/setup.yaml"),
            "version: 1\nindex:\n  debounce_ms: 200\n  poll_ms: 100\n",
        )
        .unwrap();
        fs::write(project.path().join("Kept.php"), "<?php class Kept {}").unwrap();
        let free = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = free.local_addr().unwrap().to_string();
        drop(free);
        let process = Command::new(env!("CARGO_BIN_EXE_code-atlas"))
            .arg("serve")
            .env("ATLAS_PROJECT_ROOT", project.path())
            .env("ATLAS_DATABASE_URL", url())
            .env("ATLAS_BIND", &address)
            .env("ATLAS_AGENT_TOKEN", "agent-recovery")
            .env("ATLAS_REVIEW_TOKEN", "review-recovery")
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Self {
            process,
            address,
            _project: project,
        }
    }

    fn send(&self, method: &str, path: &str, body: &str) -> Option<(u16, Value)> {
        let mut stream = TcpStream::connect(&self.address).ok()?;
        write!(stream, "{method} {path} HTTP/1.1\r\nHost: atlas\r\nAuthorization: Bearer review-recovery\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).ok()?;
        let mut reply = String::new();
        stream.read_to_string(&mut reply).ok()?;
        let (head, body) = reply.split_once("\r\n\r\n")?;
        let status = head.split(' ').nth(1)?.parse().ok()?;
        Some((status, serde_json::from_str(body).unwrap_or_default()))
    }

    fn wait_for(&self, what: &str, state: &str) {
        let started = Instant::now();
        loop {
            let indexing = self.send("GET", "/api/indexing", "");
            if indexing
                .as_ref()
                .is_some_and(|(_, body)| body["state"] == state && body["reindex_queued"] == false)
            {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "{what}: {indexing:?}"
            );
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn finds_the_class(&self) -> bool {
        let (status, body) = self.send("GET", "/api/search?q=Kept", "").unwrap();
        assert_eq!(status, 200, "{body}");
        !body["nodes"].as_array().unwrap().is_empty()
    }
}

#[test]
#[ignore = "requires ATLAS_TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
fn a_running_server_recovers_from_lost_connections_and_a_failed_rebuild() {
    let _ = repository();
    admin("DROP TRIGGER IF EXISTS refuse ON atlas_nodes; TRUNCATE atlas_source_files, atlas_nodes CASCADE");
    let server = Server::start();
    server.wait_for("first index", "completed");
    assert!(server.finds_the_class());

    drop_connections();
    for _ in 0..10 {
        assert!(server.finds_the_class(), "every slot of the pool recovers");
    }
    assert_eq!(server.send("GET", "/health", "").unwrap().0, 200);

    admin("CREATE OR REPLACE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'refused'; END $$; CREATE TRIGGER refuse BEFORE INSERT ON atlas_nodes FOR EACH ROW EXECUTE FUNCTION refuse()");
    let (status, _) = server
        .send("POST", "/api/atlas/reset", r#"{"confirm":"reset"}"#)
        .unwrap();
    assert_eq!(status, 200);
    server.wait_for("rebuild fails", "failed");
    admin("DROP TRIGGER refuse ON atlas_nodes");
    server.wait_for("rebuild is repeated", "completed");
    assert!(server.finds_the_class(), "the unchanged file is back");
}
