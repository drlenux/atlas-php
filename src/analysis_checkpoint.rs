//! Disk checkpoint after language analysis so a restart can skip re-running PHP
//! when sources are unchanged and only framework enrich (or publish) was missing.
//!
//! Layout under `project/.atlas/checkpoint/`:
//! - `meta.json` — format, language id + path→MD5 of the analyzed corpus
//! - `nodes.jsonl` / `edges.jsonl` / `diagnostics.jsonl`

use crate::domain::{Diagnostic, Edge, GraphSnapshot, Node};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{BufRead, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
};

const META: &str = "meta.json";
const NODES: &str = "nodes.jsonl";
const EDGES: &str = "edges.jsonl";
const DIAGNOSTICS: &str = "diagnostics.jsonl";
/// Raised when the analysis starts to record more: a graph saved earlier lacks it.
const FORMAT: u32 = 2;

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Meta {
    #[serde(default)]
    format: u32,
    language: String,
    hashes: BTreeMap<String, String>,
}

/// Persist a post-language graph when framework enrich still has to run.
pub fn save(
    dir: &Path,
    language: &str,
    hashes: &BTreeMap<String, String>,
    graph: &GraphSnapshot,
) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let meta = Meta {
        format: FORMAT,
        language: language.into(),
        hashes: hashes.clone(),
    };
    let tmp = dir.join("meta.json.tmp");
    fs::write(
        &tmp,
        serde_json::to_vec_pretty(&meta).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    write_jsonl(dir.join(NODES), graph.nodes.iter())?;
    write_jsonl(dir.join(EDGES), graph.edges.iter())?;
    write_jsonl(dir.join(DIAGNOSTICS), graph.diagnostics.iter())?;
    fs::rename(&tmp, dir.join(META)).map_err(|e| e.to_string())?;
    Ok(())
}

/// Restore when `meta` format/language/hashes match the current corpus; otherwise `Ok(None)`.
pub fn load(
    dir: &Path,
    language: &str,
    hashes: &BTreeMap<String, String>,
) -> Result<Option<GraphSnapshot>, String> {
    let meta_path = dir.join(META);
    if !meta_path.is_file() {
        return Ok(None);
    }
    let raw = fs::read(&meta_path).map_err(|e| e.to_string())?;
    let meta: Meta = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    if meta.format != FORMAT || meta.language != language || &meta.hashes != hashes {
        return Ok(None);
    }
    let nodes = read_jsonl::<Node>(dir.join(NODES))?;
    let edges = read_jsonl::<Edge>(dir.join(EDGES))?;
    let diagnostics = read_jsonl::<Diagnostic>(dir.join(DIAGNOSTICS))?;
    Ok(Some(GraphSnapshot {
        nodes,
        edges,
        diagnostics,
        spill_dir: None,
    }))
}

pub fn clear(dir: &Path) -> Result<(), String> {
    if dir.exists() {
        fs::remove_dir_all(dir).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn dir_for_project(project_root: &Path) -> PathBuf {
    project_root.join(".atlas").join("checkpoint")
}

/// Hashes of paths that a language plugin will see (extension filter already applied).
pub fn hashes_for_paths(
    all: &BTreeMap<String, String>,
    paths: impl IntoIterator<Item = impl AsRef<str>>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for path in paths {
        let path = path.as_ref();
        if let Some(hash) = all.get(path) {
            out.insert(path.to_owned(), hash.clone());
        }
    }
    out
}

fn write_jsonl<T: Serialize>(path: PathBuf, rows: impl Iterator<Item = T>) -> Result<(), String> {
    let mut out = BufWriter::new(File::create(path).map_err(|e| e.to_string())?);
    for row in rows {
        serde_json::to_writer(&mut out, &row).map_err(|e| e.to_string())?;
        out.write_all(b"\n").map_err(|e| e.to_string())?;
    }
    out.flush().map_err(|e| e.to_string())
}

fn read_jsonl<T: for<'de> serde::Deserialize<'de>>(path: PathBuf) -> Result<Vec<T>, String> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.is_empty() {
            continue;
        }
        out.push(serde_json::from_str(&line).map_err(|e| e.to_string())?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::SourceSpan;
    use serde_json::json;

    #[test]
    fn roundtrip_and_hash_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let mut hashes = BTreeMap::from([("a.php".into(), "aaa".into())]);
        let graph = GraphSnapshot {
            nodes: vec![Node {
                id: "function:a".into(),
                kind: "function".into(),
                name: "a".into(),
                qualified_name: "a".into(),
                span: SourceSpan {
                    path: "a.php".into(),
                    start_line: 1,
                    end_line: 1,
                },
                metadata: json!({}),
                trust: 1,
                revision: 0,
            }],
            edges: Vec::new(),
            diagnostics: vec![Diagnostic {
                path: "bad.php".into(),
                line: 1,
                code: "parse_error".into(),
                message: "x".into(),
            }],
            spill_dir: None,
        };
        save(dir.path(), "php", &hashes, &graph).unwrap();
        let loaded = load(dir.path(), "php", &hashes).unwrap().unwrap();
        assert_eq!(loaded.nodes.len(), 1);
        assert_eq!(loaded.diagnostics.len(), 1);
        hashes.insert("a.php".into(), "bbb".into());
        assert!(load(dir.path(), "php", &hashes).unwrap().is_none());
        hashes.insert("a.php".into(), "aaa".into());
        let meta = dir.path().join(META);
        let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&meta).unwrap()).unwrap();
        old.as_object_mut().unwrap().remove("format");
        fs::write(&meta, old.to_string()).unwrap();
        assert!(load(dir.path(), "php", &hashes).unwrap().is_none());
        clear(dir.path()).unwrap();
        assert!(load(dir.path(), "php", &BTreeMap::new()).unwrap().is_none());
    }
}
