use code_atlas::{
    config::Config,
    consistency::{self, CheckOptions},
    http::{self, HttpConfig, RpcReply},
    indexer::IndexCoordinator,
    panic_guard,
    postgres::PostgresRepository,
    project::{discover, pending_paths, Debouncer},
    repository::Repository,
    service::AtlasService,
    service_pool::ServicePool,
};
use std::{
    collections::BTreeMap,
    io::{self, BufRead, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

fn main() {
    if let Err(error) = execute() {
        eprintln!("code-atlas: {error}");
        std::process::exit(1);
    }
}

fn execute() -> Result<(), Box<dyn std::error::Error>> {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "serve".into());
    if mode == "--help" || mode == "help" {
        println!("code-atlas [serve|index|check [files]|migrate|stdio|plugins|healthcheck]\nConfiguration: ATLAS_* environment variables; see .env.example and README.md");
        return Ok(());
    }
    if mode == "plugins" {
        println!("{}", code_atlas::plugins::registry().catalog());
        return Ok(());
    }
    if mode == "healthcheck" {
        return healthcheck();
    }
    if mode == "check" {
        return check();
    }
    if !["serve", "index", "migrate", "stdio"].contains(&mode.as_str()) {
        return Err("unknown command; use --help".into());
    }
    let config = Config::from_env()?;
    let log = code_atlas::logging::AtlasLog::open(&config.project_root, &config.logging)?;
    let mut repository = PostgresRepository::connect(&config.database_url)?;
    repository.migrate()?;
    let mut service = AtlasService::new(Box::new(repository));
    if mode == "migrate" {
        eprintln!("schema ready");
        return Ok(());
    }
    if mode == "index" {
        let report = IndexCoordinator::new(config.clone())
            .with_log(log)
            .index(&mut service)?;
        refresh_docs(&mut service, &config)?;
        println!("{}", serde_json::to_string(&report)?);
        return Ok(());
    }
    let http_config = HttpConfig {
        agent_token: config.agent_token.clone(),
        review_token: config.review_token.clone(),
        allowed_origins: config.allowed_origins.clone(),
        max_request_bytes: config.max_request_bytes,
        max_context_nodes: config.max_context_nodes,
        max_context_depth: config.max_context_depth,
        project_root: config.project_root.clone(),
        watch_dirs: config.watch_dirs.clone(),
        excludes: config.excludes.clone(),
        include_vendor: config.include_vendor,
        declaration_paths: config.declaration_paths.clone(),
        language_plugins: config.language_plugins.clone(),
        framework_plugins: config.framework_plugins.clone(),
        max_file_bytes: config.max_file_bytes,
        grep_max_file_bytes: config.grep_max_file_bytes,
        test_paths: config.test_paths.clone(),
        grep_excludes: config.grep_excludes.clone(),
        read_excludes: config.read_excludes.clone(),
        areas: config.areas.clone(),
        log: log.clone(),
        mcp_hook: config.mcp_hook.clone(),
        omit_resolutions: config.omit_resolutions.clone(),
        ollama_enabled: config.ollama_enabled,
        ollama_url: config.ollama_url.clone(),
        ollama_model: config.ollama_model.clone(),
    };
    if mode == "stdio" {
        return stdio(&mut service, &http_config);
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(config.cpu_limit.ceil().clamp(1.0, 32.0) as usize)
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind(config.bind).await?;
        // Shared progress + separate DB connections: MCP reads run in parallel; the
        // indexer holds its own service so a publication does not stall /mcp.
        let progress = service.indexing_progress();
        let pool_size = (config.cpu_limit.ceil() as usize).clamp(2, 8);
        let mut pool_services = Vec::with_capacity(pool_size);
        pool_services.push(service.with_progress(progress.clone()));
        for _ in 1..pool_size {
            let repo = PostgresRepository::connect(&config.database_url)
                .map_err(|e| std::io::Error::other(e.message))?;
            pool_services.push(AtlasService::new(Box::new(repo)).with_progress(progress.clone()));
        }
        let index_repo = PostgresRepository::connect(&config.database_url)
            .map_err(|e| std::io::Error::other(e.message))?;
        let index_service = Arc::new(Mutex::new(
            AtlasService::new(Box::new(index_repo)).with_progress(progress.clone()),
        ));
        let pool = ServicePool::new(pool_services);
        eprintln!(
            "code-atlas listening on {} (mcp_pool={} + indexer)",
            config.bind,
            pool.len()
        );
        let app = http::router(pool, http_config);
        let stop = Arc::new(AtomicBool::new(false));
        spawn_watcher(index_service, config, log, stop.clone());
        let result = axum::serve(listener, app)
            .with_graceful_shutdown(shutdown())
            .await;
        stop.store(true, Ordering::Relaxed);
        result
    })?;
    Ok(())
}

/// Compares incremental and full graphs on a copy of the project; its database stays untouched.
fn check() -> Result<(), Box<dyn std::error::Error>> {
    let config = Config::from_env()?;
    let mut options = CheckOptions::default();
    if let Some(files) = std::env::args().nth(2) {
        options.files = files
            .parse()
            .ok()
            .filter(|files| *files > 0)
            .ok_or("check: the number of files per kind of edit must be positive")?;
    }
    if let Ok(url) = std::env::var("ATLAS_CHECK_DATABASE_URL") {
        let mut repository = PostgresRepository::connect(&url)?;
        // Before the migration: a database in use must not change at all. A failed read
        // means there is no schema yet.
        if repository.nodes().is_ok_and(|nodes| !nodes.is_empty()) {
            return Err("check: ATLAS_CHECK_DATABASE_URL already holds a graph".into());
        }
        repository.migrate()?;
        options.repository = Some(Box::new(repository));
    }
    let outcome = consistency::check(&config, options, &mut |line| println!("{line}"))?;
    if !outcome.differences.is_empty() {
        return Err(format!(
            "check: {} kinds of differences after {} edits",
            outcome.differences.len(),
            outcome.edits
        )
        .into());
    }
    println!("graphs are equal after {} edits", outcome.edits);
    Ok(())
}

fn stdio(
    service: &mut AtlasService,
    config: &HttpConfig,
) -> Result<(), Box<dyn std::error::Error>> {
    // Stdio attaches to an existing indexed PostgreSQL atlas. It does not start another watcher.
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let stdout = io::stdout();
    let mut writer = stdout.lock();
    loop {
        let mut line = Vec::new();
        let read = std::io::Read::take(&mut reader, config.max_request_bytes as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if read == 0 {
            break;
        }
        if line.len() > config.max_request_bytes {
            return Err("MCP message exceeds ATLAS_MAX_REQUEST_BYTES".into());
        }
        let response = match serde_json::from_slice(&line) {
            Ok(request) => http::dispatch_rpc(service, request, config),
            Err(_) => RpcReply::Response(
                serde_json::json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
            ),
        };
        if let RpcReply::Response(response) = response {
            serde_json::to_writer(&mut writer, &response)?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
    }
    Ok(())
}

fn spawn_watcher(
    service: Arc<Mutex<AtlasService>>,
    config: Config,
    log: code_atlas::logging::AtlasLog,
    stop: Arc<AtomicBool>,
) {
    let progress = panic_guard::lock(&service).indexing_progress();
    // The observer scans files independently of builds, so pending changes are
    // reported while a build runs; the builder consumes its latest scan.
    let latest: Arc<Mutex<Option<BTreeMap<String, String>>>> = Arc::default();
    let published: Arc<Mutex<Option<BTreeMap<String, String>>>> = Arc::default();
    spawn_observer(
        config.clone(),
        stop.clone(),
        progress.clone(),
        latest.clone(),
        published.clone(),
    );
    thread::spawn(move || {
        let mut coordinator = IndexCoordinator::new(config.clone())
            .with_log(log)
            .with_progress(progress.clone());
        let mut debounce = Debouncer::new(config.debounce_ms);
        // Restore path→MD5 baseline from PostgreSQL so unchanged files are skipped.
        {
            let mut service = panic_guard::lock(&service);
            if coordinator.restore_from(&mut service).unwrap_or(false) {
                if let Some(files) = coordinator.published_files().cloned() {
                    debounce.seed(files.clone());
                    *panic_guard::lock(&published) = Some(files);
                }
            }
        }
        let started = Instant::now();
        let mut next_docs = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            // A panic in analysis or publication fails this pass; the watcher thread survives.
            let mut indexed_now = false;
            let attempt = panic_guard::run(|| -> Result<(), String> {
                let Some(signature) = panic_guard::lock(&latest).clone() else {
                    return Ok(());
                };
                let changed = debounce.observe(&signature, started.elapsed().as_millis() as u64);
                // Never start a second build while one is running (avoids OOM from overlap).
                if progress.snapshot().state == "running" {
                    return Ok(());
                }
                // A reviewer's manual request (or a reset) runs a full rebuild.
                let full = progress.take_reindex_request();
                if full || changed {
                    // Analysis runs outside the service lock; only publication is serialized.
                    let prepared = if full {
                        coordinator.prepare()?
                    } else {
                        coordinator.prepare_changes()?
                    };
                    let mut service = panic_guard::lock(&service);
                    let report = coordinator.publish(&mut service, prepared)?;
                    indexed_now = true;
                    drop(service);
                    let files = coordinator.published_files().cloned();
                    if let Some(files) = &files {
                        progress.set_pending_paths(pending_paths(files, &signature));
                    }
                    *panic_guard::lock(&published) = files;
                    eprintln!(
                        "indexed ({}): {} nodes, {} edges, {} diagnostics",
                        coordinator
                            .last_scope()
                            .map_or("full".to_owned(), |scope| format!("{} files", scope.len())),
                        report.nodes,
                        report.edges,
                        report.diagnostics
                    );
                }
                Ok(())
            })
            .unwrap_or_else(|panic| Err(format!("indexing panicked: {panic}")));
            if let Err(error) = attempt {
                if progress.snapshot().state != "failed" {
                    if progress.snapshot().state != "running" {
                        progress.start(config.poll_ms);
                    }
                    progress.fail(&error);
                }
                eprintln!("indexing: {error}");
                debounce.retry_after(started.elapsed().as_millis() as u64);
            } else if config.ollama_enabled
                && progress.snapshot().state != "running"
                && (indexed_now || Instant::now() >= next_docs)
            {
                next_docs = Instant::now() + Duration::from_secs(30);
                refresh_docs_shared(&service, &config);
            }
            thread::sleep(Duration::from_millis(config.poll_ms));
        }
    });
}

fn refresh_docs(service: &mut AtlasService, config: &Config) -> Result<(), String> {
    if !config.ollama_enabled {
        return Ok(());
    }
    let embedder =
        code_atlas::docs::OllamaEmbedder::parse(&config.ollama_url, &config.ollama_model)?;
    let stored = service
        .document_hashes()
        .map_err(|error| error.to_string())?;
    let update = code_atlas::docs::index_markdown(&config.project_root, &stored, &embedder)?;
    service
        .store_documents(&update.files, &update.remove)
        .map_err(|error| error.to_string())?;
    if update.report.embedded_files > 0 || update.report.removed > 0 {
        eprintln!(
            "docs: {} files, {} embedded, {} chunks, {} removed",
            update.report.files,
            update.report.embedded_files,
            update.report.embedded_chunks,
            update.report.removed
        );
    }
    Ok(())
}

/// Walk and embed outside the indexer lock; only the hash read and the write take it.
fn refresh_docs_shared(service: &Arc<Mutex<AtlasService>>, config: &Config) {
    let embedder =
        match code_atlas::docs::OllamaEmbedder::parse(&config.ollama_url, &config.ollama_model) {
            Ok(embedder) => embedder,
            Err(error) => {
                eprintln!("docs: {error}");
                return;
            }
        };
    let stored = {
        let mut service = panic_guard::lock(service);
        match service.document_hashes() {
            Ok(stored) => stored,
            Err(error) => {
                eprintln!("docs: {error}");
                return;
            }
        }
    };
    let update = match code_atlas::docs::index_markdown(&config.project_root, &stored, &embedder) {
        Ok(update) => update,
        Err(error) => {
            eprintln!("docs: {error}");
            return;
        }
    };
    let mut service = panic_guard::lock(service);
    if let Err(error) = service.store_documents(&update.files, &update.remove) {
        eprintln!("docs: {error}");
        return;
    }
    if update.report.embedded_files > 0 || update.report.removed > 0 {
        eprintln!(
            "docs: {} files, {} embedded, {} chunks, {} removed",
            update.report.files,
            update.report.embedded_files,
            update.report.embedded_chunks,
            update.report.removed
        );
    }
}

fn spawn_observer(
    config: Config,
    stop: Arc<AtomicBool>,
    progress: code_atlas::progress::IndexingProgress,
    latest: Arc<Mutex<Option<BTreeMap<String, String>>>>,
    published: Arc<Mutex<Option<BTreeMap<String, String>>>>,
) {
    thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            match discover(&config) {
                Ok(scan) => {
                    if let Some(files) = published.lock().ok().and_then(|p| p.clone()) {
                        progress.set_pending_paths(pending_paths(&files, &scan.files));
                    }
                    if let Ok(mut latest) = latest.lock() {
                        *latest = Some(scan.files);
                    }
                }
                Err(error) => eprintln!("watching: {error}"),
            }
            thread::sleep(Duration::from_millis(config.poll_ms));
        }
    });
}

async fn shutdown() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("install SIGTERM handler");
        tokio::select! {_=tokio::signal::ctrl_c()=>{},_=term.recv()=>{}}
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn healthcheck() -> Result<(), Box<dyn std::error::Error>> {
    use std::{
        io::Read,
        net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream},
    };
    let mut address: SocketAddr = std::env::var("ATLAS_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8080".into())
        .parse()?;
    if address.ip().is_unspecified() {
        address.set_ip(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(3))?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    stream.write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
    let mut response = String::new();
    stream.take(1024).read_to_string(&mut response)?;
    if !response.starts_with("HTTP/1.1 200 ") {
        return Err("health endpoint did not return 200".into());
    }
    Ok(())
}
