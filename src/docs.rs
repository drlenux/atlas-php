//! Markdown embeddings. The walk is separate from the PHP graph: every `*.md`
//! under the project root, including `vendor`, and none of the setup excludes.
//! It runs only when `.atlas/setup.yaml` sets `ollama.enabled`.

use md5::{Digest, Md5};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

/// `nomic-embed-text`. The column is `vector(768)`; another model is rejected at runtime.
pub const EMBEDDING_DIM: usize = 768;
/// Bumped when the text sent to the model changes, so stored hashes no longer match.
const EMBED_REVISION: &str = "2";
const CHUNK_MAX: usize = 1200;
const MAX_MARKDOWN_BYTES: u64 = 2_097_152;
const EMBED_BATCH: usize = 8;
const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

const SKIP_DIRS: &[&str] = &[
    ".git",
    ".idea",
    ".vscode",
    ".agents",
    ".codex",
    ".claude",
    ".atlas",
    "node_modules",
    "target",
];

#[derive(Clone, Debug, PartialEq)]
pub struct DocChunk {
    pub id: String,
    pub start_line: i32,
    pub content: String,
    pub embedding: Vec<f32>,
    /// Section heading used only while embedding. Empty before the first heading.
    pub heading: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DocHit {
    pub path: String,
    pub start_line: i32,
    pub content: String,
    pub distance: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreparedFile {
    pub path: String,
    pub hash: String,
    pub chunks: Vec<DocChunk>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocReport {
    pub files: usize,
    pub embedded_files: usize,
    pub embedded_chunks: usize,
    pub removed: usize,
}

pub struct MarkdownUpdate {
    pub report: DocReport,
    pub files: Vec<PreparedFile>,
    pub remove: Vec<String>,
}

pub trait Embedder {
    fn embed(&self, inputs: &[String]) -> Result<Vec<Vec<f32>>, String>;
}

/// Files whose content hash differs from `stored`, plus paths that disappeared.
pub fn index_markdown(
    root: &Path,
    stored: &BTreeMap<String, String>,
    embedder: &dyn Embedder,
) -> Result<MarkdownUpdate, String> {
    let root = root
        .canonicalize()
        .map_err(|error| format!("cannot resolve project root: {error}"))?;
    let mut keep = BTreeSet::new();
    let mut pending = Vec::new();
    let mut files = 0usize;
    for path in markdown_paths(&root)? {
        files += 1;
        keep.insert(path.clone());
        let absolute = root.join(&path);
        let metadata =
            fs::metadata(&absolute).map_err(|error| format!("cannot inspect {path}: {error}"))?;
        if metadata.len() > MAX_MARKDOWN_BYTES {
            continue;
        }
        let bytes = fs::read(&absolute).map_err(|error| format!("cannot read {path}: {error}"))?;
        let Some(text) = String::from_utf8(bytes).ok() else {
            continue;
        };
        let hash = file_stamp(&text);
        if stored.get(&path).is_some_and(|known| known == &hash) {
            continue;
        }
        pending.push(PreparedFile {
            path,
            hash,
            chunks: chunk_markdown(&text)
                .into_iter()
                .map(|chunk| DocChunk {
                    id: String::new(),
                    start_line: chunk.start_line,
                    content: chunk.content,
                    embedding: Vec::new(),
                    heading: chunk.heading,
                })
                .collect(),
        });
    }
    let remove: Vec<String> = stored
        .keys()
        .filter(|path| !keep.contains(*path))
        .cloned()
        .collect();
    let prepared = embed_pending(&pending, embedder)?;
    let embedded_chunks = prepared.iter().map(|file| file.chunks.len()).sum();
    Ok(MarkdownUpdate {
        report: DocReport {
            files,
            embedded_files: prepared.len(),
            embedded_chunks,
            removed: remove.len(),
        },
        files: prepared,
        remove,
    })
}

fn embed_pending(
    pending: &[PreparedFile],
    embedder: &dyn Embedder,
) -> Result<Vec<PreparedFile>, String> {
    let inputs: Vec<String> = pending
        .iter()
        .flat_map(|file| {
            file.chunks
                .iter()
                .map(|chunk| document_input(&file.path, &chunk.heading, &chunk.content))
        })
        .collect();
    if inputs.is_empty() {
        return Ok(pending.to_vec());
    }
    let vectors = embedder.embed(&inputs)?;
    if vectors.len() != inputs.len() {
        return Err(format!(
            "ollama returned {} embeddings for {} chunks",
            vectors.len(),
            inputs.len()
        ));
    }
    let mut vectors = vectors.into_iter();
    let mut files = Vec::with_capacity(pending.len());
    for file in pending {
        let mut chunks = Vec::with_capacity(file.chunks.len());
        for chunk in &file.chunks {
            let Some(embedding) = vectors.next() else {
                return Err("ollama returned fewer embeddings than chunks".into());
            };
            let content = chunk.content.replace('\0', "");
            let id =
                content_hash(format!("{}\n{}\n{content}", file.path, chunk.start_line).as_bytes());
            chunks.push(DocChunk {
                id,
                start_line: chunk.start_line,
                content,
                embedding,
                heading: chunk.heading.clone(),
            });
        }
        files.push(PreparedFile {
            path: file.path.clone(),
            hash: file.hash.clone(),
            chunks,
        });
    }
    Ok(files)
}

/// Relative `*.md` paths. `vendor` is included. Tool, VCS and IDE directories are not.
pub fn markdown_paths(root: &Path) -> Result<Vec<String>, String> {
    let mut paths = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let entries = fs::read_dir(&dir).map_err(|error| {
            let relative = dir
                .strip_prefix(root)
                .map(|path| path.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| dir.display().to_string());
            format!("cannot read {relative}: {error}")
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let metadata = fs::symlink_metadata(&path)
                .map_err(|error| format!("cannot inspect {}: {error}", path.display()))?;
            if metadata.file_type().is_symlink() {
                continue;
            }
            if metadata.is_dir() {
                if SKIP_DIRS.contains(&name.as_ref()) || crate::worktree::is_linked(&path) {
                    continue;
                }
                pending.push(path);
                continue;
            }
            if metadata.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
            {
                let relative = path
                    .strip_prefix(root)
                    .map_err(|_| "path escaped project".to_owned())?
                    .to_string_lossy()
                    .replace('\\', "/");
                paths.push(relative);
            }
        }
    }
    paths.sort();
    Ok(paths)
}

pub struct MarkdownChunk {
    pub start_line: i32,
    pub content: String,
    /// ATX heading in force for this chunk. A later piece of the same section keeps it.
    pub heading: String,
}

pub fn chunk_markdown(text: &str) -> Vec<MarkdownChunk> {
    let mut chunks = Vec::new();
    let mut buf = String::new();
    let mut buf_start = 1i32;
    let mut line_no = 1i32;
    let mut heading = String::new();
    for line in text.split_inclusive('\n') {
        let split =
            !buf.trim().is_empty() && (line.starts_with('#') || buf.len() + line.len() > CHUNK_MAX);
        if split {
            push_chunk(&mut chunks, buf_start, &buf, &heading);
            buf.clear();
        }
        if line.starts_with('#') {
            heading = line.trim().to_owned();
        }
        if buf.is_empty() {
            buf_start = line_no;
        }
        buf.push_str(line);
        line_no = line_no.saturating_add(1);
    }
    push_chunk(&mut chunks, buf_start, &buf, &heading);
    chunks
}

fn push_chunk(chunks: &mut Vec<MarkdownChunk>, start: i32, buf: &str, heading: &str) {
    let trimmed = buf.trim();
    if !trimmed.is_empty() {
        chunks.push(MarkdownChunk {
            start_line: start,
            content: trimmed.to_owned(),
            heading: heading.to_owned(),
        });
    }
}

/// Text sent to the embedding model. `content` stored for the agent stays unchanged.
pub fn document_input(path: &str, heading: &str, content: &str) -> String {
    let mut out = format!("search_document: {path}\n");
    if !heading.is_empty() && !content.starts_with(heading) {
        out.push_str(heading);
        out.push('\n');
    }
    out.push_str(content);
    out
}

/// Question text sent to the same model.
pub fn query_input(query: &str) -> String {
    format!("search_query: {query}")
}

pub fn is_vendor_doc(path: &str) -> bool {
    path == "vendor" || path.starts_with("vendor/")
}

pub fn vector_literal(values: &[f32]) -> Result<String, String> {
    if values.len() != EMBEDDING_DIM {
        return Err(format!(
            "embedding has {} dimensions, the index stores {EMBEDDING_DIM}",
            values.len()
        ));
    }
    let mut out = String::from("[");
    for (index, value) in values.iter().enumerate() {
        if !value.is_finite() {
            return Err("embedding has a non-finite value".into());
        }
        if index > 0 {
            out.push(',');
        }
        out.push_str(&value.to_string());
    }
    out.push(']');
    Ok(out)
}

/// A relative folder such as `docs` or `vendor/yiisoft`. Empty means the whole tree.
pub fn normalize_doc_prefix(raw: &str) -> Result<Option<String>, String> {
    let prefix = raw.trim().trim_matches('/');
    if prefix.is_empty() {
        return Ok(None);
    }
    let ok = !prefix.contains('\\')
        && !prefix.contains('%')
        && !prefix.contains('_')
        && prefix
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..");
    if !ok {
        return Err("path_prefix must be a relative folder".into());
    }
    Ok(Some(prefix.to_owned()))
}

/// Chunk text is the answer. `files` / `chunks` tell an empty index apart from a miss.
pub fn format_hits(hits: &[DocHit], files: u64, chunks: u64, vendor_excluded: bool) -> String {
    let vendor = if vendor_excluded {
        " vendor=excluded"
    } else {
        ""
    };
    let mut out = format!(
        "# docs hits={} files={files} chunks={chunks}{vendor}\n# cosine distance, 0 is closest. Hits are nearest first. Continue with atlas_read path and around_line.\n",
        hits.len()
    );
    for hit in hits {
        out.push_str(&format!(
            "## {}:{} distance={}\n{}\n",
            hit.path,
            hit.start_line,
            hit.distance.trim(),
            hit.content
        ));
    }
    out
}

fn content_hash(bytes: &[u8]) -> String {
    format!("{:x}", Md5::digest(bytes))
}

/// Content hash plus the embedding-scheme revision. An older stamp is re-embedded.
fn file_stamp(text: &str) -> String {
    format!("{EMBED_REVISION}:{}", content_hash(text.as_bytes()))
}

pub struct OllamaEmbedder {
    host: String,
    port: u16,
    path: String,
    model: String,
}

impl OllamaEmbedder {
    pub fn parse(url: &str, model: &str) -> Result<Self, String> {
        let model = model.trim();
        if model.is_empty() {
            return Err("ollama.model is empty".into());
        }
        let rest = url
            .trim()
            .strip_prefix("http://")
            .ok_or("ATLAS_OLLAMA_URL must be http://host:port")?;
        if rest.is_empty() || rest.contains("://") {
            return Err("ATLAS_OLLAMA_URL must be http://host:port".into());
        }
        let (hostport, raw_path) = rest.split_once('/').unwrap_or((rest, ""));
        let path = if raw_path.is_empty() {
            "/api/embed".to_owned()
        } else {
            format!("/{raw_path}")
        };
        let (host, port) = match hostport.rsplit_once(':') {
            Some((host, port)) if !host.is_empty() => {
                let port = port
                    .parse()
                    .map_err(|_| "ATLAS_OLLAMA_URL has an invalid port".to_owned())?;
                (host.to_owned(), port)
            }
            _ => (hostport.to_owned(), 80),
        };
        if host.is_empty() {
            return Err("ATLAS_OLLAMA_URL must be http://host:port".into());
        }
        Ok(Self {
            host,
            port,
            path,
            model: model.to_owned(),
        })
    }

    fn post(&self, body: &str) -> Result<String, String> {
        let address = (self.host.as_str(), self.port)
            .to_socket_addrs()
            .map_err(|error| self.reach_error(&error.to_string()))?
            .next()
            .ok_or_else(|| self.reach_error("address did not resolve"))?;
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(5))
            .map_err(|error| self.reach_error(&error.to_string()))?;
        stream
            .set_read_timeout(Some(Duration::from_secs(120)))
            .map_err(|error| format!("ollama timeout: {error}"))?;
        stream
            .set_write_timeout(Some(Duration::from_secs(30)))
            .map_err(|error| format!("ollama timeout: {error}"))?;
        let host = if self.port == 80 {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        };
        let request = format!(
            "POST {} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            self.path,
            body.len()
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|error| format!("ollama write failed: {error}"))?;
        stream
            .flush()
            .map_err(|error| format!("ollama write failed: {error}"))?;
        let raw = read_limited(&mut stream, MAX_RESPONSE_BYTES)?;
        let (headers, raw_body) = split_http(&raw)?;
        let status = status_code(&headers)?;
        let payload = decode_body(&headers, &raw_body)?;
        let text = String::from_utf8_lossy(&payload).into_owned();
        if status != 200 {
            return Err(self.model_error(&format!("HTTP {status}: {text}")));
        }
        Ok(text)
    }

    fn reach_error(&self, detail: &str) -> String {
        format!(
            "cannot reach ollama at http://{}:{} ({detail}). Start it with: docker compose up -d ollama && docker compose exec ollama ollama pull {}",
            self.host, self.port, self.model
        )
    }

    fn model_error(&self, message: &str) -> String {
        if message.to_ascii_lowercase().contains("not found") {
            format!(
                "ollama: {message}. Pull the model: docker compose exec ollama ollama pull {}",
                self.model
            )
        } else {
            format!("ollama: {message}")
        }
    }
}

impl Embedder for OllamaEmbedder {
    fn embed(&self, inputs: &[String]) -> Result<Vec<Vec<f32>>, String> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(inputs.len());
        for batch in inputs.chunks(EMBED_BATCH) {
            let body = serde_json::json!({"model": self.model, "input": batch}).to_string();
            let response = self.post(&body)?;
            let vectors = parse_embeddings(&response).map_err(|error| self.model_error(&error))?;
            if vectors.len() != batch.len() {
                return Err(format!(
                    "ollama returned {} embeddings for {} inputs",
                    vectors.len(),
                    batch.len()
                ));
            }
            for vector in vectors {
                if vector.len() != EMBEDDING_DIM {
                    return Err(format!(
                        "model {} returned {} dimensions, the index stores {EMBEDDING_DIM} (nomic-embed-text)",
                        self.model,
                        vector.len()
                    ));
                }
                out.push(vector);
            }
        }
        Ok(out)
    }
}

fn parse_embeddings(body: &str) -> Result<Vec<Vec<f32>>, String> {
    let value: Value = serde_json::from_str(body)
        .map_err(|error| format!("ollama response is not JSON: {error}"))?;
    if let Some(error) = value.get("error").and_then(Value::as_str) {
        return Err(error.to_owned());
    }
    let Some(rows) = value.get("embeddings").and_then(Value::as_array) else {
        return Err("ollama response has no embeddings".into());
    };
    rows.iter()
        .map(|row| {
            let Some(numbers) = row.as_array() else {
                return Err("ollama embedding is not an array".into());
            };
            numbers
                .iter()
                .map(|number| {
                    number
                        .as_f64()
                        .map(|value| value as f32)
                        .ok_or_else(|| "ollama embedding is not numeric".to_owned())
                })
                .collect()
        })
        .collect()
}

fn read_limited(stream: &mut TcpStream, max: usize) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    while buf.len() < max {
        let read = stream
            .read(&mut chunk)
            .map_err(|error| format!("ollama read failed: {error}"))?;
        if read == 0 {
            return Ok(buf);
        }
        buf.extend_from_slice(&chunk[..read]);
    }
    Err("ollama response is too large".into())
}

fn split_http(raw: &[u8]) -> Result<(String, Vec<u8>), String> {
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or("ollama response has no header end")?;
    let headers = String::from_utf8_lossy(&raw[..split]).into_owned();
    Ok((headers, raw[split + 4..].to_vec()))
}

fn status_code(headers: &str) -> Result<u16, String> {
    let line = headers.lines().next().unwrap_or("");
    line.split_whitespace()
        .nth(1)
        .ok_or_else(|| format!("ollama status line is invalid: {line}"))?
        .parse()
        .map_err(|_| format!("ollama status line is invalid: {line}"))
}

fn decode_body(headers: &str, raw: &[u8]) -> Result<Vec<u8>, String> {
    if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        decode_chunked(raw)
    } else {
        Ok(raw.to_vec())
    }
}

fn decode_chunked(raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut rest = raw;
    loop {
        let split = rest
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or("truncated chunk size")?;
        let size_line =
            std::str::from_utf8(&rest[..split]).map_err(|_| "chunk size is not utf-8")?;
        let size_text = size_line.split(';').next().unwrap_or("");
        let size = usize::from_str_radix(size_text.trim(), 16)
            .map_err(|_| format!("bad chunk size {size_line}"))?;
        rest = &rest[split + 2..];
        if size == 0 {
            break;
        }
        if rest.len() < size + 2 {
            return Err("truncated chunk".into());
        }
        out.extend_from_slice(&rest[..size]);
        if &rest[size..size + 2] != b"\r\n" {
            return Err("chunk missing CRLF".into());
        }
        rest = &rest[size + 2..];
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingEmbed(AtomicUsize);
    impl Embedder for CountingEmbed {
        fn embed(&self, inputs: &[String]) -> Result<Vec<Vec<f32>>, String> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(inputs
                .iter()
                .map(|text| {
                    let mut vector = vec![0.0; EMBEDDING_DIM];
                    vector[0] = text.len() as f32;
                    vector
                })
                .collect())
        }
    }

    fn temp_tree() -> std::path::PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "atlas-docs-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("vendor/pkg")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        fs::create_dir_all(root.join(".atlas")).unwrap();
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(root.join("README.md"), "# App\n\nhello\n").unwrap();
        fs::write(root.join("vendor/pkg/README.md"), "# Lib\n\nvendor text\n").unwrap();
        fs::write(root.join("docs/guide.MD"), "# Guide\n").unwrap();
        fs::write(root.join(".git/README.md"), "git\n").unwrap();
        fs::write(root.join("node_modules/pkg/README.md"), "modules\n").unwrap();
        fs::write(root.join(".atlas/notes.md"), "local\n").unwrap();
        fs::write(root.join("vendor/pkg/lib.php"), "<?php\n").unwrap();
        root
    }

    #[test]
    fn markdown_walk_includes_vendor_and_skips_tool_dirs() {
        let root = temp_tree();
        let paths = markdown_paths(&root).unwrap();
        assert_eq!(
            paths,
            vec![
                "README.md".to_owned(),
                "docs/guide.MD".to_owned(),
                "vendor/pkg/README.md".to_owned(),
            ]
        );
    }

    #[test]
    fn chunks_split_on_headings_and_keep_the_start_line() {
        let chunks = chunk_markdown("# Title\n\nalpha\n\n# Next\n\nbeta\n");
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].start_line, 1);
        assert!(chunks[0].content.contains("alpha"));
        assert!(!chunks[0].content.contains("Next"));
        assert_eq!(chunks[1].start_line, 5);
        assert!(chunks[1].content.starts_with("# Next"));
        assert_eq!(chunks[1].heading, "# Next");
    }

    #[test]
    fn unchanged_files_are_not_embedded_and_removed_paths_are_listed() {
        let root = temp_tree();
        let embedder = CountingEmbed(AtomicUsize::new(0));
        let first = index_markdown(&root, &BTreeMap::new(), &embedder).unwrap();
        assert_eq!(first.report.files, 3);
        assert_eq!(first.files.len(), 3);
        assert!(embedder.0.load(Ordering::Relaxed) > 0);
        assert!(first
            .files
            .iter()
            .any(|file| file.path == "vendor/pkg/README.md"));
        assert!(first.files.iter().all(|file| file.hash.starts_with("2:")));
        let stored: BTreeMap<_, _> = first
            .files
            .iter()
            .map(|file| (file.path.clone(), file.hash.clone()))
            .collect();
        let embedder = CountingEmbed(AtomicUsize::new(0));
        let mut extra = stored.clone();
        extra.insert("gone.md".into(), "stale".into());
        let second = index_markdown(&root, &extra, &embedder).unwrap();
        assert!(
            second.files.is_empty(),
            "unchanged markdown must not be re-embedded"
        );
        assert_eq!(embedder.0.load(Ordering::Relaxed), 0);
        assert_eq!(second.remove, vec!["gone.md".to_owned()]);
    }

    #[test]
    fn embeddings_json_and_chunked_body_decode() {
        let body = format!(
            "{{\"embeddings\":[[{}]]}}",
            (0..EMBEDDING_DIM)
                .map(|index| if index == 0 { "0.5" } else { "0" })
                .collect::<Vec<_>>()
                .join(",")
        );
        let vectors = parse_embeddings(&body).unwrap();
        assert_eq!(vectors.len(), 1);
        assert_eq!(vectors[0][0], 0.5);
        assert!(parse_embeddings("{\"error\":\"model not found\"}")
            .unwrap_err()
            .contains("not found"));
        let chunked = b"5\r\nhello\r\n0\r\n\r\n";
        assert_eq!(decode_chunked(chunked).unwrap(), b"hello");
    }

    #[test]
    fn ollama_url_rejects_https_and_accepts_a_host() {
        assert!(OllamaEmbedder::parse("https://ollama:11434", "nomic-embed-text").is_err());
        let client = OllamaEmbedder::parse("http://ollama:11434", "nomic-embed-text").unwrap();
        assert_eq!(client.host, "ollama");
        assert_eq!(client.port, 11434);
        assert_eq!(client.path, "/api/embed");
    }

    #[test]
    fn doc_answer_keeps_the_chunk_and_rejects_a_parent_prefix() {
        let text = format_hits(
            &[DocHit {
                path: "docs/install.md".into(),
                start_line: 12,
                content: "Copy setup.yaml into .atlas.".into(),
                distance: "0.18\n".into(),
            }],
            4,
            9,
            true,
        );
        assert!(text.starts_with("# docs hits=1 files=4 chunks=9 vendor=excluded\n"));
        assert!(!text.contains("0.45"));
        assert!(
            text.contains("## docs/install.md:12 distance=0.18\nCopy setup.yaml into .atlas.\n")
        );
        assert_eq!(
            normalize_doc_prefix(" vendor/yiisoft/ ")
                .unwrap()
                .as_deref(),
            Some("vendor/yiisoft")
        );
        assert!(normalize_doc_prefix("../docs").is_err());
        assert!(normalize_doc_prefix("").unwrap().is_none());
        let long = format!("# Title\n\n{}\n\nrest of section\n", "word ".repeat(400));
        let pieces = chunk_markdown(&long);
        assert!(pieces.len() >= 2);
        assert_eq!(pieces[1].heading, "# Title");
        assert!(!pieces[1].content.starts_with("# Title"));
        let embedded = document_input("docs/a.md", &pieces[1].heading, &pieces[1].content);
        assert!(embedded.starts_with("search_document: docs/a.md\n# Title\n"));
        assert_eq!(
            document_input("docs/a.md", &pieces[0].heading, &pieces[0].content)
                .matches("# Title")
                .count(),
            1
        );
        assert_eq!(query_input("когда бонус"), "search_query: когда бонус");
    }

    #[test]
    fn migration_creates_the_vector_extension_and_is_applied() {
        let sql = include_str!("../migrations/004_atlas_docs.sql");
        assert!(sql.contains("CREATE EXTENSION IF NOT EXISTS vector"));
        assert!(sql.contains("vector(768)"));
        let source = include_str!("postgres.rs");
        assert!(source.contains("004_atlas_docs.sql"));
    }
}
