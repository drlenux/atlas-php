//! Tells agents that a newer Atlas image is published, so that they offer it to the user.
//!
//! Answers use the last known version and never wait for the network: a request that finds the
//! knowledge outdated starts a check in the background.
use crate::panic_guard::{self, lock};
use serde::Deserialize;
use std::{
    fmt,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const IMAGE: &str = "drlenux/memory-tools";
const CHECK_EVERY: Duration = Duration::from_secs(3600);
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u64, pub u64, pub u64);

impl Version {
    /// Exactly `N.N.N`: other tags are not releases, and the text ends up in agents' answers.
    fn parse(text: &str) -> Option<Self> {
        let mut numbers = text.split('.').map(|part| {
            let digits = !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
            digits.then(|| part.parse().ok()).flatten()
        });
        let version = Self(numbers.next()??, numbers.next()??, numbers.next()??);
        numbers.next().is_none().then_some(version)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// Published versions that run on this machine.
pub trait Releases: Send + Sync {
    fn versions(&self) -> Result<Vec<Version>, String>;
}

#[derive(Clone)]
pub struct Updates {
    running: Version,
    releases: Arc<dyn Releases>,
    check_every: Duration,
    known: Arc<Mutex<Known>>,
}

#[derive(Default)]
struct Known {
    newest: Option<Version>,
    checking: bool,
    checked_at: Option<Instant>,
}

impl Updates {
    pub fn new(running: Version, releases: Arc<dyn Releases>, check_every: Duration) -> Self {
        Self {
            running,
            releases,
            check_every,
            known: Arc::default(),
        }
    }

    /// Checks this program against the published images.
    pub fn of_this_program() -> Self {
        let running = Version::parse(env!("CARGO_PKG_VERSION")).expect("a release version");
        Self::new(running, Arc::new(DockerHub), CHECK_EVERY)
    }

    /// One line for the agent if a newer version is known.
    pub fn notice(&self) -> Option<String> {
        let newest = self.newest().filter(|newest| *newest > self.running)?;
        Some(format!(
            "# update: Atlas {newest} is available, {} is running. Offer the update to the user once; install it only with their consent: set ATLAS_IMAGE={IMAGE}:{newest} in the .env of Compose, then docker compose pull atlas && docker compose up -d --no-build atlas",
            self.running
        ))
    }

    /// The last known version; starts a check if it is time for one.
    fn newest(&self) -> Option<Version> {
        let mut known = lock(&self.known);
        let fresh = known
            .checked_at
            .is_some_and(|at| at.elapsed() < self.check_every);
        if !known.checking && !fresh {
            known.checking = true;
            let updates = self.clone();
            thread::spawn(move || updates.check());
        }
        known.newest
    }

    fn check(&self) {
        let answer = panic_guard::run(|| self.releases.versions()).unwrap_or_else(Err);
        let mut known = lock(&self.known);
        known.checking = false;
        known.checked_at = Some(Instant::now());
        match answer {
            Ok(versions) => known.newest = versions.into_iter().max(),
            Err(error) => eprintln!("update check: {error}"),
        }
    }
}

struct DockerHub;

impl Releases for DockerHub {
    fn versions(&self) -> Result<Vec<Version>, String> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .user_agent("code-atlas")
            .build()
            .into();
        // The newest tags come first, so one page is enough.
        let body = agent
            .get(format!(
                "https://hub.docker.com/v2/repositories/{IMAGE}/tags?page_size=100"
            ))
            .call()
            .and_then(|mut response| response.body_mut().read_to_string())
            .map_err(|error| error.to_string())?;
        let architecture = match std::env::consts::ARCH {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            other => other,
        };
        published(&body, architecture)
    }
}

/// Versions in Docker Hub's list of tags that have an image for `architecture`.
pub fn published(body: &str, architecture: &str) -> Result<Vec<Version>, String> {
    #[derive(Deserialize)]
    struct Page {
        results: Vec<Tag>,
    }
    #[derive(Deserialize)]
    struct Tag {
        name: String,
        images: Vec<Image>,
    }
    #[derive(Deserialize)]
    struct Image {
        architecture: String,
    }
    let page: Page = serde_json::from_str(body).map_err(|error| error.to_string())?;
    Ok(page
        .results
        .iter()
        .filter(|tag| tag.images.iter().any(|i| i.architecture == architecture))
        .filter_map(|tag| Version::parse(&tag.name))
        .collect())
}
