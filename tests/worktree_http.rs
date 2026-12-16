//! WORKTREE-01, WORKTREE-02, WORKTREE-03, WORKTREE-06 through the MCP endpoint.
mod worktree_fixture;

use axum::{body::Body, http::Request, Router};
use code_atlas::{
    http::{dispatch_rpc, router, HttpConfig, RpcReply},
    service_pool::ServicePool,
    worktree_graphs::WorktreeGraphs,
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tower::ServiceExt;
use worktree_fixture::{write, Project};

struct Server {
    project: Project,
    graphs: Arc<WorktreeGraphs>,
    app: Router,
}

/// `feature` has `A::added`; its graph is not prepared yet.
fn server() -> Server {
    let project = Project::new(3);
    let checkout = project.add("feature");
    write(
        &checkout.join("app/a.php"),
        "<?php class A { function base() {} function added() {} }",
    );
    let graphs = Arc::new(project.graphs(Duration::from_secs(3600)));
    let mut config = HttpConfig::new(&project.config, Default::default());
    config.worktrees = Some(graphs.clone());
    let app = router(ServicePool::one(project.store.main.service()), config);
    Server {
        project,
        graphs,
        app,
    }
}

impl Server {
    async fn rpc(&self, body: Value, header: Option<&str>) -> Value {
        let mut request = Request::post("/mcp")
            .header("authorization", "Bearer agent")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", "2025-11-25");
        if let Some(header) = header {
            request = request.header("X-Atlas-Worktree", header);
        }
        let request = request.body(Body::from(body.to_string())).unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    /// `(isError, text)` of a tool call.
    async fn call(&self, name: &str, arguments: Value, header: Option<&str>) -> (bool, String) {
        let reply = self
            .rpc(
                json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":name,"arguments":arguments}}),
                header,
            )
            .await;
        assert_eq!(reply["id"], 7);
        let result = &reply["result"];
        let text = result["content"][0]["text"].as_str();
        (
            result["isError"] == true,
            text.unwrap_or_else(|| panic!("{reply}")).to_owned(),
        )
    }

    async fn prepare(&self) {
        let (failed, _) = self
            .call(
                "atlas_search",
                json!({"query":"added","worktree":"feature"}),
                None,
            )
            .await;
        assert!(failed);
        self.graphs.step();
    }
}

#[tokio::test]
async fn each_checkout_answers_for_itself() {
    let server = server();
    server.prepare().await;

    let query = json!({"query":"added","mode":"symbol"});
    let (failed, main) = server.call("atlas_search", query.clone(), None).await;
    assert!(
        !failed && main.contains("nodes=0") && !main.contains("worktree="),
        "{main}"
    );

    let checkout = server.project.root.join(".claude/worktrees/feature/app");
    let path = checkout.display().to_string();
    for header in ["feature", &path] {
        let (failed, text) = server
            .call("atlas_search", query.clone(), Some(header))
            .await;
        assert!(
            !failed && text.contains("worktree=feature") && text.contains("A::added"),
            "{text}"
        );
    }

    // The argument wins over a client-wide header.
    let argument = json!({"query":"added","mode":"symbol","worktree":"main"});
    let (_, text) = server.call("atlas_search", argument, Some("feature")).await;
    assert!(
        text.contains("nodes=0") && !text.contains("worktree="),
        "{text}"
    );
}

#[tokio::test]
async fn file_tools_work_before_the_graph_is_ready() {
    let server = server();
    let grep = json!({"query":"function added","worktree":"feature"});
    let (failed, text) = server.call("atlas_grep", grep, None).await;
    assert!(
        !failed && text.contains("app/a.php:1:") && text.contains("worktree=feature"),
        "{text}"
    );
    let read = json!({"path":"app/a.php","worktree":"feature"});
    let (failed, text) = server.call("atlas_read", read, None).await;
    assert!(!failed && text.contains("added"), "{text}");

    for (tool, arguments) in [
        ("atlas_search", json!({"query":"added"})),
        ("atlas_outline", json!({"entity_id":"class:A"})),
        ("atlas_read", json!({"entity_id":"method:A::base"})),
        (
            "atlas_batch",
            json!({"calls":[{"tool":"atlas_grep","query":"a"},{"tool":"atlas_outline","entity_id":"class:A"}]}),
        ),
    ] {
        let (failed, text) = server.call(tool, arguments, Some("feature")).await;
        assert!(
            failed && text.contains("has no graph yet"),
            "{tool}: {text}"
        );
    }
}

#[tokio::test]
async fn a_batch_belongs_to_one_worktree() {
    let server = server();
    server.prepare().await;
    let batch = json!({"worktree":"feature","calls":[
        {"tool":"atlas_search","arguments":{"query":"added","mode":"symbol"}},
        {"tool":"atlas_grep","arguments":{"query":"added"}}
    ]});
    let (failed, text) = server.call("atlas_batch", batch, None).await;
    assert!(!failed && text.contains("worktree=feature"), "{text}");
    assert!(
        text.contains("A::added") && text.contains("app/a.php:1:"),
        "{text}"
    );
}

#[tokio::test]
async fn an_unknown_worktree_is_an_error_not_the_main_graph() {
    let server = server();
    for (argument, header) in [
        (json!("typo"), None),
        (json!(null), Some("/elsewhere/typo")),
    ] {
        let arguments = json!({"query":"base","worktree":argument});
        let (failed, text) = server.call("atlas_search", arguments, header).await;
        assert!(
            failed && text.contains("typo") && text.contains("feature"),
            "{text}"
        );
    }
    let reply = server
        .rpc(
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"atlas_search","arguments":{"query":"a","worktree":5}}}),
            None,
        )
        .await;
    assert_eq!(reply["error"]["code"], -32602, "{reply}");
}

#[tokio::test]
async fn corrections_are_refused_in_a_worktree() {
    let server = server();
    server.prepare().await;
    let correction = json!({"kind":"node","id":"method:A::base","expected_revision":1,
        "patch":{"metadata":{"note":"x"}},"reason":"test","worktree":"feature"});
    let (failed, text) = server.call("atlas_correct", correction, None).await;
    assert!(failed && text.contains("main checkout"), "{text}");
    assert!(server
        .project
        .store
        .main
        .service()
        .pending_reviews(5)
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn clients_learn_about_the_argument() {
    let server = server();
    let list = server
        .rpc(
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
            Some("typo"),
        )
        .await;
    for tool in list["result"]["tools"].as_array().unwrap() {
        let offered = tool["inputSchema"]["properties"].get("worktree").is_some();
        assert_eq!(offered, tool["name"] != "atlas_correct", "{}", tool["name"]);
    }
    let hello = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}});
    let hello = server.rpc(hello, None).await;
    assert!(hello["result"]["instructions"]
        .as_str()
        .unwrap()
        .contains("worktree"));
}

#[tokio::test]
async fn reset_closes_worktree_graphs() {
    let server = server();
    server.prepare().await;
    let request = Request::post("/api/atlas/reset")
        .header("authorization", "Bearer reviewer")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"confirm":"reset"}"#))
        .unwrap();
    assert!(server
        .app
        .clone()
        .oneshot(request)
        .await
        .unwrap()
        .status()
        .is_success());
    let (failed, text) = server
        .call("atlas_search", json!({"query":"added"}), Some("feature"))
        .await;
    assert!(failed, "{text}");
}

#[test]
fn stdio_names_the_transport_that_supports_worktrees() {
    let project = Project::new(3);
    let config = HttpConfig::new(&project.config, Default::default());
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"atlas_search","arguments":{"query":"a","worktree":"feature"}}});
    let RpcReply::Response(reply) =
        dispatch_rpc(&mut project.store.main.service(), request, &config)
    else {
        panic!("no reply")
    };
    assert_eq!(reply["result"]["isError"], true);
    assert!(reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("HTTP"));
}
