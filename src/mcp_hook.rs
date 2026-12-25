//! Optional MCP response post-processor from `.atlas/setup.yaml` `mcp.response_script`.
//!
//! The script receives the tool text on stdin and must print the replacement on stdout.
//! Env: `ATLAS_MCP_TOOL`, `ATLAS_PROJECT_ROOT`. Relative path only; timeout-bounded.
use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

const DEFAULT_TIMEOUT_SECS: u64 = 5;
const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpHook {
    /// Absolute path to a bash script under the project root.
    pub script: Option<PathBuf>,
    pub project_root: PathBuf,
    pub timeout_secs: u64,
}

impl McpHook {
    pub fn from_setup(
        project_root: &Path,
        relative: Option<&str>,
        timeout_secs: Option<u64>,
    ) -> Result<Self, String> {
        let timeout_secs = timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS).clamp(1, 30);
        let Some(relative) = relative.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(Self {
                script: None,
                project_root: project_root.to_path_buf(),
                timeout_secs,
            });
        };
        if Path::new(relative).is_absolute()
            || Path::new(relative)
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(
                "mcp.response_script in .atlas/setup.yaml must be a relative path inside the project"
                    .into(),
            );
        }
        let path = project_root.join(relative);
        if !path.is_file() {
            return Err(format!(
                "mcp.response_script in .atlas/setup.yaml not found: {relative}"
            ));
        }
        Ok(Self {
            script: Some(path),
            project_root: project_root.to_path_buf(),
            timeout_secs,
        })
    }

    pub fn enabled(&self) -> bool {
        self.script.is_some()
    }
}

/// Runs the optional script; on failure keeps the original text and logs to stderr.
pub fn process_tool_text(hook: &McpHook, tool: &str, text: String) -> String {
    let Some(script) = &hook.script else {
        return text;
    };
    match run_script(script, &hook.project_root, tool, &text, hook.timeout_secs) {
        Ok(out) => out,
        Err(error) => {
            eprintln!("mcp.response_script ({tool}): {error}; using original response");
            text
        }
    }
}

fn run_script(
    script: &Path,
    project_root: &Path,
    tool: &str,
    text: &str,
    timeout_secs: u64,
) -> Result<String, String> {
    let mut child = Command::new("/bin/bash")
        .arg(script)
        .current_dir(project_root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/tmp")
        .env("ATLAS_MCP_TOOL", tool)
        .env("ATLAS_PROJECT_ROOT", project_root.display().to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn: {e}"))?;

    // All three pipes move at once: a full one would stop the script, and Atlas with it.
    // The threads are not joined, a process left by the script may keep a pipe open.
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    if let Some(mut stdin) = child.stdin.take() {
        let text = text.to_owned();
        // A script may leave input unread; its exit code tells whether it succeeded.
        thread::spawn(move || stdin.write_all(text.as_bytes()));
    }
    let stdout = collect(child.stdout.take());
    let stderr = collect(child.stderr.take());

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("timed out after {timeout_secs}s"));
            }
            Ok(None) => thread::sleep(Duration::from_millis(25)),
            Err(e) => return Err(format!("wait: {e}")),
        }
    };
    let received = |pipe: Receiver<io::Result<Vec<u8>>>| {
        pipe.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| format!("output still open after {timeout_secs}s"))?
            .map_err(|e| format!("read output: {e}"))
    };

    let stdout = received(stdout)?;
    // Before the exit code: a script cut off at the limit fails because of it.
    if stdout.len() > MAX_OUTPUT_BYTES {
        return Err(format!("stdout exceeds {MAX_OUTPUT_BYTES} bytes"));
    }
    if !status.success() {
        let stderr = received(stderr).unwrap_or_default();
        return Err(format!(
            "exit {}: {}",
            status.code().unwrap_or(-1),
            String::from_utf8_lossy(&stderr).trim()
        ));
    }
    String::from_utf8(stdout).map_err(|e| format!("stdout utf-8: {e}"))
}

/// Reads a pipe in its own thread, one byte past the limit at most.
fn collect(pipe: Option<impl Read + Send + 'static>) -> Receiver<io::Result<Vec<u8>>> {
    let (done, result) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = pipe.map_or(Ok(0), |pipe| {
            pipe.take(MAX_OUTPUT_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
        });
        let _ = done.send(read.map(|_| bytes));
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp_script(body: &str) -> (PathBuf, PathBuf) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "atlas-hook-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("hook.sh");
        std::fs::write(&script, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        (root, script)
    }

    #[test]
    fn script_transforms_stdin() {
        let (root, script) = temp_script("#!/bin/bash\ntr a-z A-Z\n");
        let hook = McpHook {
            script: Some(script),
            project_root: root,
            timeout_secs: 5,
        };
        let out = process_tool_text(&hook, "atlas_search", "hello".into());
        assert_eq!(out, "HELLO");
    }

    #[test]
    fn timeout_keeps_original() {
        let (root, script) = temp_script("#!/bin/bash\nsleep 3\ncat\n");
        let hook = McpHook {
            script: Some(script),
            project_root: root,
            timeout_secs: 1,
        };
        let out = process_tool_text(&hook, "atlas_search", "keep".into());
        assert_eq!(out, "keep");
    }

    /// Runs the hook in a thread: a hang must fail the test, not stop the suite.
    fn within(limit: Duration, body: &str, timeout_secs: u64, text: String) -> String {
        let (root, script) = temp_script(body);
        let hook = McpHook {
            script: Some(script),
            project_root: root,
            timeout_secs,
        };
        let (done, result) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(process_tool_text(&hook, "atlas_search", text)));
        result.recv_timeout(limit).expect("the hook hangs")
    }

    fn large() -> String {
        "a line of a large response\n".repeat(40_000)
    }

    #[test]
    fn large_response_is_transformed_completely() {
        let out = within(
            Duration::from_secs(20),
            "#!/bin/bash\ntr a-z A-Z\n",
            10,
            large(),
        );
        assert!(out == large().to_uppercase(), "got {} bytes", out.len());
    }

    #[test]
    fn script_that_ignores_a_large_input_is_stopped_in_time() {
        let limit = Duration::from_secs(4);
        assert!(within(limit, "#!/bin/bash\nsleep 8\n", 1, large()) == large());
    }

    #[test]
    fn script_may_leave_input_unread() {
        let limit = Duration::from_secs(10);
        assert_eq!(
            within(limit, "#!/bin/bash\necho short\n", 5, large()),
            "short\n"
        );
    }

    #[test]
    fn endless_output_keeps_the_original() {
        let limit = Duration::from_secs(15);
        assert_eq!(
            within(limit, "#!/bin/bash\nyes\n", 10, "keep".into()),
            "keep"
        );
    }

    #[test]
    fn relative_path_must_exist() {
        let root = std::env::temp_dir();
        let err = McpHook::from_setup(&root, Some("missing-hook.sh"), None).unwrap_err();
        assert!(err.contains("not found"), "{err}");
    }
}
