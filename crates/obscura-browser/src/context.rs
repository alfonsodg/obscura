use std::path::PathBuf;
use std::sync::Arc;

use obscura_js::ops::OriginStorage;
use obscura_net::{CookieJar, ObscuraHttpClient, RobotsCache, StealthPlatform};

pub struct BrowserContext {
    pub id: String,
    pub cookie_jar: Arc<CookieJar>,
    /// `localStorage` backing store, keyed by origin. Owned by the context
    /// rather than by a V8 realm, so an entry written in one document is still
    /// there in the next (issue #678).
    pub local_storage: Arc<OriginStorage>,
    pub indexed_db: Arc<obscura_js::indexed_db::IndexedDbStorage>,
    pub http_client: Arc<ObscuraHttpClient>,
    pub user_agent: String,
    /// The UA the caller set explicitly (`--user-agent`), or `None` when the
    /// profile default was resolved. Stealth mode uses it for the wire UA and
    /// navigator.userAgent; `None` keeps the stealth defaults.
    pub user_agent_override: Option<String>,
    pub platform: String,
    pub ua_platform: String,
    pub ua_platform_version: String,
    pub stealth_platform: StealthPlatform,
    pub proxy_url: Option<String>,
    pub robots_cache: Arc<RobotsCache>,
    pub obey_robots: bool,
    pub stealth: bool,
    /// When true, CDP-driven navigation to file:// URLs is permitted.
    /// Default is false: a remote CDP client cannot point the browser
    /// at /etc/shadow even if Obscura is running as a privileged user.
    /// Flip on via `obscura serve --allow-file-access` for legitimate
    /// local-HTML testing workflows. Enforced by `Page` navigation itself,
    /// so every CDP and MCP route is covered; the CLI's own `obscura fetch
    /// file://...` opts its local context in. A page can never drive
    /// itself from a web origin into file:// regardless of this flag.
    /// Use `set_allow_file_access` to keep the transport permission in sync.
    pub allow_file_access: bool,
    pub storage_dir: Option<PathBuf>,
    /// When true, the http client allows fetching localhost / RFC1918 /
    /// link-local addresses. Set via `--allow-private-network` (issue #33).
    /// Independent of `allow_file_access` because they cover different threat
    /// models: file:// is a local file-system read, while private-network is
    /// the broader SSRF gate from issue #4.
    pub allow_private_network: bool,
}

/// One origin's persisted `localStorage`. The origin is inside the file, so the
/// file name only has to be unique and stable, not reversible.
#[derive(serde::Serialize, serde::Deserialize)]
struct StoredOriginStorage<T = Vec<(String, String)>> {
    origin: String,
    /// `[key, value]` pairs in insertion order, the order `Storage.key(i)` uses.
    entries: T,
}

/// Filename-safe stem for an origin: a sanitized prefix for readability plus the
/// full FNV-1a digest of the origin, so `https://a-b.example` and
/// `https://a_b.example` cannot share a file.
fn storage_file_stem(origin: &str) -> String {
    let prefix: String = origin
        .chars()
        .take(48)
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '_' })
        .collect();
    let mut digest: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in origin.as_bytes() {
        digest ^= u64::from(*byte);
        digest = digest.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{prefix}-{digest:016x}")
}

/// Write through a temporary file so an interrupted write cannot leave a
/// half-written profile behind.
fn write_file_atomically(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// Restore `{storage_dir}/localStorage/*.json` into a fresh store.
fn load_web_storage(storage: &OriginStorage, dir: Option<&PathBuf>) {
    use std::io::Read;
    let Some(dir) = dir else { return };
    let root = dir.join("localStorage");
    let Ok(read_dir) = std::fs::read_dir(&root) else { return };
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json")
            || !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        // A 5 MiB store can expand sixfold when encoded as JSON escapes.
        let mut contents = String::new();
        let limit = 32 * 1024 * 1024;
        let read = std::fs::File::open(&path).and_then(|file| file.take(limit + 1).read_to_string(&mut contents));
        if read.is_err() || contents.len() as u64 > limit {
            tracing::warn!("Failed to read {}", path.display());
            continue;
        }
        match serde_json::from_str::<StoredOriginStorage>(&contents) {
            Ok(stored) => {
                let valid_origin = stored.origin == "file://" || url::Url::parse(&stored.origin)
                    .is_ok_and(|url| url.origin().ascii_serialization() == stored.origin && stored.origin != "null");
                if !valid_origin || !storage.load(&stored.origin, stored.entries) {
                    tracing::warn!("Ignoring invalid or over-budget {}", path.display());
                }
            }
            Err(e) => tracing::warn!("Ignoring unreadable {}: {}", path.display(), e),
        }
    }
}

/// One origin's persisted IndexedDB, `{storage_dir}/indexedDB/<stem>.json`.
#[derive(serde::Serialize, serde::Deserialize)]
struct StoredOriginIndexedDb {
    origin: String,
    databases: Vec<obscura_js::indexed_db::StoredDatabase>,
}

/// Create a profile directory, owner-only on unix.
fn create_private_dir(path: &std::path::Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// Restore `{storage_dir}/indexedDB/*.json`. A file that cannot be read or does
/// not validate is skipped with a warning; it never stops the others or startup.
fn load_indexed_db(storage: &obscura_js::indexed_db::IndexedDbStorage, dir: Option<&PathBuf>) {
    use std::io::Read;
    let Some(dir) = dir else { return };
    let Ok(read_dir) = std::fs::read_dir(dir.join("indexedDB")) else { return };
    // The 64 MiB record budget can grow when encoded as JSON escapes.
    let limit: u64 = 256 * 1024 * 1024;
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json")
            || !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let mut contents = Vec::new();
        let read = std::fs::File::open(&path).and_then(|file| file.take(limit + 1).read_to_end(&mut contents));
        if read.is_err() || contents.len() as u64 > limit {
            tracing::warn!("Failed to read {}", path.display());
            continue;
        }
        match serde_json::from_slice::<StoredOriginIndexedDb>(&contents) {
            Ok(stored) => {
                let valid_origin = stored.origin == "file://" || url::Url::parse(&stored.origin)
                    .is_ok_and(|url| url.origin().ascii_serialization() == stored.origin);
                if !valid_origin || !storage.load(&stored.origin, stored.databases) {
                    tracing::warn!("Ignoring invalid or over-budget {}", path.display());
                }
            }
            Err(e) => tracing::warn!("Ignoring unreadable {}: {}", path.display(), e),
        }
    }
}

impl BrowserContext {
    pub fn new(id: String) -> Self {
        Self::_new_inner(id, None, false, None, None, false)
    }

    /// Create a BrowserContext with an optional storage directory.
    /// When `storage_dir` is set, cookies are automatically loaded from
    /// `{storage_dir}/cookies.json` on creation.
    pub fn with_storage(
        id: String,
        storage_dir: Option<PathBuf>,
    ) -> Self {
        Self::_new_inner(id, None, false, None, storage_dir, false)
    }

    /// Create a BrowserContext with full options including storage_dir.
    pub fn with_storage_full(
        id: String,
        proxy_url: Option<String>,
        stealth: bool,
        user_agent: Option<String>,
        storage_dir: Option<PathBuf>,
    ) -> Self {
        Self::_new_inner(id, proxy_url, stealth, user_agent, storage_dir, false)
    }

    /// Variant that also accepts the `allow_private_network` opt-in. All
    /// pre-existing constructors default it to `false`; callers that want the
    /// CLI's `--allow-private-network` (issue #33) behaviour go through here.
    pub fn with_storage_and_network(
        id: String,
        proxy_url: Option<String>,
        stealth: bool,
        user_agent: Option<String>,
        storage_dir: Option<PathBuf>,
        allow_private_network: bool,
    ) -> Self {
        Self::_new_inner(id, proxy_url, stealth, user_agent, storage_dir, allow_private_network)
    }

    fn _new_inner(
        id: String,
        proxy_url: Option<String>,
        stealth: bool,
        user_agent: Option<String>,
        storage_dir: Option<PathBuf>,
        allow_private_network: bool,
    ) -> Self {
        let cookie_jar = Arc::new(CookieJar::new());

        // Restore cookies from disk if storage_dir is configured
        if let Some(ref dir) = storage_dir {
            let cookie_path = dir.join("cookies.json");
            if cookie_path.exists() {
                match cookie_jar.load_from_file(&cookie_path) {
                    Ok(n) if n > 0 => {
                        tracing::info!("Loaded {} cookies from {}", n, cookie_path.display());
                    }
                    Ok(_) => {}
                    Err(e) => {
                        tracing::warn!("Failed to load cookies from {}: {}", cookie_path.display(), e);
                    }
                }
            }
        }

        let mut client = ObscuraHttpClient::with_full_options(
            cookie_jar.clone(),
            proxy_url.as_deref(),
            allow_private_network,
        );
        if stealth {
            client.block_trackers = true;
        }
        let profile = crate::profiles::select_profile();
        let user_agent_override = user_agent.clone();
        let resolved_ua = user_agent.unwrap_or_else(|| profile.user_agent.to_string());
        // An explicit Android UA also works without selecting a stealth transport.
        let (platform, ua_platform, ua_platform_version) = match user_agent_override.as_deref().map(StealthPlatform::from_user_agent) {
            Some(p @ StealthPlatform::Android) => (p.navigator_platform(), p.ua_platform(), p.ua_platform_version()),
            _ => (profile.platform, profile.ua_platform, profile.ua_platform_version),
        };
        // Sync the http client's UA at construction so navigation requests pick it
        // up before any async setup runs. The lock has no other holders here, so
        // try_write always succeeds; we fall back silently if it ever fails.
        if let Ok(mut guard) = client.user_agent.try_write() {
            *guard = resolved_ua.clone();
        }
        let http_client = Arc::new(client);
        let local_storage = Arc::new(OriginStorage::default());
        if let Some(ref dir) = storage_dir {
            load_web_storage(&local_storage, Some(dir));
        }

        let indexed_db = Arc::new(obscura_js::indexed_db::IndexedDbStorage::default());
        load_indexed_db(&indexed_db, storage_dir.as_ref());

        BrowserContext {
            id,
            cookie_jar,
            local_storage,
            indexed_db,
            http_client,
            user_agent: resolved_ua,
            user_agent_override,
            platform: platform.to_string(),
            ua_platform: ua_platform.to_string(),
            ua_platform_version: ua_platform_version.to_string(),
            stealth_platform: StealthPlatform::default(),
            proxy_url,
            robots_cache: Arc::new(RobotsCache::new()),
            obey_robots: false,
            stealth,
            allow_file_access: false,
            storage_dir,
            allow_private_network,
        }
    }

    /// Sets the file:// opt-in on the context and on its http client, whose
    /// loader enforces it for every fetch, not only for navigation. Assigning
    /// the field directly leaves the client refusing file://.
    pub fn set_allow_file_access(&mut self, allow: bool) {
        self.allow_file_access = allow;
        self.http_client.set_allow_file_access(allow);
    }

    pub fn with_options(id: String, proxy_url: Option<String>, stealth: bool) -> Self {
        Self::with_full_options(id, proxy_url, stealth, None)
    }

    pub fn with_full_options(
        id: String,
        proxy_url: Option<String>,
        stealth: bool,
        user_agent: Option<String>,
    ) -> Self {
        Self::_new_inner(id, proxy_url, stealth, user_agent, None, false)
    }

    pub fn with_proxy(id: String, proxy_url: Option<String>) -> Self {
        Self::with_options(id, proxy_url, false)
    }

    /// Private CDP state; only the server's persistence context writes the profile.
    pub fn connection_copy(&self, id: String) -> Self {
        let mut copy = self.isolated_copy(id, true);
        copy.local_storage = Arc::new(self.local_storage.isolated_snapshot());
        // Starts from the profile's committed databases, like localStorage; the
        // server merges this connection's changes back when it ends.
        copy.indexed_db = Arc::new(self.indexed_db.isolated_snapshot());
        copy.storage_dir = None;
        copy
    }

    /// Create a context with the same browser configuration but independent
    /// mutable network state. Persistent copies start with the template's
    /// current cookies; incognito copies start empty and never write to the
    /// template's storage directory.
    pub fn isolated_copy(&self, id: String, persistent: bool) -> Self {
        let cookie_jar = Arc::new(CookieJar::new());
        if persistent {
            cookie_jar.copy_from(&self.cookie_jar);
        }

        let mut client = ObscuraHttpClient::with_full_options(
            cookie_jar.clone(),
            self.proxy_url.as_deref(),
            self.allow_private_network,
        );
        if self.stealth {
            client.block_trackers = true;
        }
        client.set_allow_file_access(self.allow_file_access);
        if let Ok(mut guard) = client.user_agent.try_write() {
            *guard = self.user_agent.clone();
        }

        BrowserContext {
            id,
            cookie_jar,
            // localStorage belongs to the profile, so a persistent copy shares
            // the template's store instead of snapshotting it: two contexts on
            // one --storage-dir would otherwise overwrite each other's origins.
            local_storage: if persistent {
                self.local_storage.clone()
            } else {
                Arc::new(OriginStorage::default())
            },
            indexed_db: if persistent { self.indexed_db.clone() }
                else { Arc::new(obscura_js::indexed_db::IndexedDbStorage::default()) },
            http_client: Arc::new(client),
            user_agent: self.user_agent.clone(),
            user_agent_override: self.user_agent_override.clone(),
            platform: self.platform.clone(),
            ua_platform: self.ua_platform.clone(),
            ua_platform_version: self.ua_platform_version.clone(),
            stealth_platform: self.stealth_platform,
            proxy_url: self.proxy_url.clone(),
            robots_cache: Arc::new(RobotsCache::new()),
            obey_robots: self.obey_robots,
            stealth: self.stealth,
            allow_file_access: self.allow_file_access,
            storage_dir: persistent.then(|| self.storage_dir.clone()).flatten(),
            allow_private_network: self.allow_private_network,
        }
    }

    /// Flush `localStorage` to `{storage_dir}/localStorage`. Only the origins
    /// that changed since the last successful write are touched, and an origin
    /// that lost its last entry has its file removed so a restart cannot
    /// resurrect it. The store is only marked clean once every touched origin
    /// reached the disk, so a failed write is retried instead of lost.
    pub fn save_local_storage(&self) {
        let Some(ref dir) = self.storage_dir else {
            return;
        };
        if !self.local_storage.is_dirty() {
            return;
        }
        let root = dir.join("localStorage");
        if let Err(e) = create_private_dir(&root) {
            tracing::warn!("Failed to create {}: {}", root.display(), e);
            return;
        }
        self.local_storage.flush_changed(|origin, entries| {
            let path = root.join(format!("{}.json", storage_file_stem(origin)));
            let result = if entries.is_empty() {
                match std::fs::remove_file(&path) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    result => result,
                }
            } else {
                let stored = StoredOriginStorage { origin: origin.to_string(), entries };
                serde_json::to_vec(&stored).map_err(std::io::Error::other)
                    .and_then(|bytes| write_file_atomically(&path, &bytes))
            };
            match result {
                Ok(()) => true,
                Err(e) => { tracing::warn!("Failed to persist {}: {}", path.display(), e); false }
            }
        });
    }

    /// Flush IndexedDB to `{storage_dir}/indexedDB`, one file per origin, only
    /// for origins whose databases changed. An origin left with no database has
    /// its file removed. A failed write stays pending for the next flush.
    pub fn save_indexed_db(&self) {
        let Some(ref dir) = self.storage_dir else {
            return;
        };
        if !self.indexed_db.is_dirty() {
            return;
        }
        let root = dir.join("indexedDB");
        if let Err(e) = create_private_dir(&root) {
            tracing::warn!("Failed to create {}: {}", root.display(), e);
            return;
        }
        self.indexed_db.flush_changed(|origin, databases| {
            let path = root.join(format!("{}.json", storage_file_stem(origin)));
            let result = if databases.is_empty() {
                match std::fs::remove_file(&path) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    result => result,
                }
            } else {
                let stored = StoredOriginIndexedDb { origin: origin.to_string(), databases: databases.to_vec() };
                serde_json::to_vec(&stored).map_err(std::io::Error::other)
                    .and_then(|bytes| write_file_atomically(&path, &bytes))
            };
            match result {
                Ok(()) => true,
                Err(e) => { tracing::warn!("Failed to persist {}: {}", path.display(), e); false }
            }
        });
    }

    /// Persist cookies, Web Storage and IndexedDB if storage_dir is configured.
    pub fn save_storage(&self) {
        self.save_local_storage();
        self.save_indexed_db();
        self.save_cookies();
    }

    /// Persist cookies to disk if storage_dir is configured.
    /// Called during graceful shutdown.
    pub fn save_cookies(&self) {
        if let Some(ref dir) = self.storage_dir {
            // `save_to_file` creates the directory itself, with owner-only
            // permissions on unix, so any failure to do so is reported below.
            let cookie_path = dir.join("cookies.json");
            if let Err(e) = self.cookie_jar.save_to_file(&cookie_path) {
                tracing::error!(
                    "Could not save cookies to {}: {}. They will not be persisted, so the next run starts without them.",
                    cookie_path.display(),
                    e
                );
            } else {
                tracing::info!("Saved cookies to {}", cookie_path.display());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn with_full_options_propagates_user_agent_to_http_client() {
        let ctx = BrowserContext::with_full_options(
            "test".to_string(),
            None,
            false,
            Some("Custom-UA/1.0".to_string()),
        );
        assert_eq!(ctx.user_agent, "Custom-UA/1.0");
        let client_ua = ctx.http_client.user_agent.read().await.clone();
        assert_eq!(client_ua, "Custom-UA/1.0");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn with_full_options_falls_back_to_chrome_default() {
        let ctx = BrowserContext::with_full_options(
            "test".to_string(),
            None,
            false,
            None,
        );
        assert!(ctx.user_agent.contains("Chrome"));
        let client_ua = ctx.http_client.user_agent.read().await.clone();
        assert!(client_ua.contains("Chrome"));
        assert_eq!(ctx.user_agent, client_ua);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn with_options_keeps_default_user_agent() {
        let ctx = BrowserContext::with_options("test".to_string(), None, false);
        assert!(ctx.user_agent.contains("Chrome"));
    }

    fn temp_storage_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "obscura-storage-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    #[test]
    fn saving_dirty_web_storage_keeps_a_new_profile_private() {
        use std::os::unix::fs::PermissionsExt;
        let parent = temp_storage_dir("private-profile");
        let dir = parent.join("profile");
        let context = BrowserContext::with_storage("private-profile".into(), Some(dir.clone()));
        assert!(context.local_storage.set("https://example.com", "token".into(), "private".into()));
        context.save_storage();
        for path in [&dir, &dir.join("localStorage")] {
            assert_eq!(std::fs::metadata(path).unwrap().permissions().mode() & 0o077, 0, "{}", path.display());
        }
        assert_eq!(std::fs::metadata(dir.join("cookies.json")).unwrap().permissions().mode() & 0o777, 0o600);
        let restored = BrowserContext::with_storage("restored".into(), Some(dir));
        assert_eq!(restored.local_storage.get("https://example.com", "token").as_deref(), Some("private"));
        std::fs::remove_dir_all(parent).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn saving_web_storage_preserves_existing_directory_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_storage_dir("existing-private-profile");
        let root = dir.join("localStorage");
        std::fs::create_dir(&root).unwrap();
        for path in [&dir, &root] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o750)).unwrap();
        }
        let context = BrowserContext::with_storage("existing-private-profile".into(), Some(dir.clone()));
        assert!(context.local_storage.set("https://example.com", "key".into(), "value".into()));
        context.save_storage();
        for path in [&dir, &root] {
            assert_eq!(std::fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o750);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// --storage-dir has to survive a restart, which is the whole point of a
    /// profile: a second context over the same directory reads back what the
    /// first one wrote.
    #[test]
    fn local_storage_retries_failed_writes_without_rewriting_successes() {
        let dir = temp_storage_dir("write-retry");
        let context = BrowserContext::with_storage("write-retry".into(), Some(dir.clone()));
        let root = dir.join("localStorage");
        std::fs::create_dir_all(&root).unwrap();
        let failed = root.join(format!("{}.json", storage_file_stem("https://failed.test")));
        let blocked = failed.with_extension("json.tmp");
        std::fs::create_dir(&blocked).unwrap();
        assert!(context.local_storage.set("https://failed.test", "token".into(), "kept".into()));
        assert!(context.local_storage.set("https://saved.test", "token".into(), "saved".into()));
        context.save_local_storage();
        assert!(context.local_storage.is_dirty(), "failed writes must remain retryable");
        assert_eq!(context.local_storage.changed_origins(), vec!["https://failed.test"]);
        std::fs::remove_dir(&blocked).unwrap();
        context.save_local_storage();
        assert!(!context.local_storage.is_dirty());
        let reloaded = BrowserContext::with_storage("reloaded".into(), Some(dir.clone()));
        assert_eq!(reloaded.local_storage.get("https://failed.test", "token").as_deref(), Some("kept"));
        assert_eq!(reloaded.local_storage.get("https://saved.test", "token").as_deref(), Some("saved"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn local_storage_ignores_non_regular_profile_files() {
        let dir = temp_storage_dir("non-regular");
        let root = dir.join("localStorage");
        std::fs::create_dir_all(&root).unwrap();
        let pipe = root.join("blocked.json");
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        let (tx, rx) = std::sync::mpsc::channel();
        let profile = dir.clone();
        let reader = std::thread::spawn(move || {
            let context = BrowserContext::with_storage("reader".into(), Some(profile));
            tx.send(context.local_storage.is_dirty()).unwrap();
        });
        let completed = rx.recv_timeout(std::time::Duration::from_secs(2));
        if completed.is_err() {
            // Release the broken reader before reporting the failure.
            std::fs::write(&pipe, b"{}").unwrap();
        }
        reader.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(completed.ok(), Some(false), "profile loading must not block on a FIFO");
    }

    #[test]
    fn local_storage_retries_failed_deletions() {
        let dir = temp_storage_dir("delete-retry");
        let context = BrowserContext::with_storage("delete-retry".into(), Some(dir.clone()));
        assert!(context.local_storage.set("https://app.test", "token".into(), "old".into()));
        context.save_local_storage();
        let path = dir.join("localStorage").join(format!("{}.json", storage_file_stem("https://app.test")));
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        context.local_storage.clear("https://app.test");
        context.save_local_storage();
        assert!(context.local_storage.is_dirty(), "a failed deletion must not be acknowledged");
        std::fs::remove_dir(&path).unwrap();
        context.save_local_storage();
        assert!(!context.local_storage.is_dirty());
        assert!(!path.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn local_storage_retries_mutations_made_during_a_flush() {
        use std::io::Read;
        use std::sync::mpsc;
        let dir = temp_storage_dir("concurrent-flush");
        let context = Arc::new(BrowserContext::with_storage("writer".into(), Some(dir.clone())));
        let other = context.isolated_copy("mutator".into(), true);
        let root = dir.join("localStorage");
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join(format!("{}.json", storage_file_stem("https://app.test")));
        let pipe = path.with_extension("json.tmp");
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        let old = "x".repeat(64 * 1024);
        assert!(context.local_storage.set("https://app.test", "token".into(), old.clone()));
        let (opened_tx, opened_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut file = std::fs::File::open(pipe).unwrap();
            opened_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).unwrap();
            bytes
        });
        let writer_context = context.clone();
        let writer = std::thread::spawn(move || writer_context.save_local_storage());
        opened_rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        let (attempted_tx, attempted_rx) = mpsc::channel();
        let (changed_tx, changed_rx) = mpsc::channel();
        let mutator = std::thread::spawn(move || {
            attempted_tx.send(()).unwrap();
            assert!(other.local_storage.set("https://app.test", "token".into(), "latest".into()));
            changed_tx.send(()).unwrap();
        });
        attempted_rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        // Let the old unlocked writer lose a mutation while its FIFO is held.
        // A serialized writer keeps the mutation blocked until the flush ends.
        let _ = changed_rx.recv_timeout(std::time::Duration::from_millis(500));
        release_tx.send(()).unwrap();
        writer.join().unwrap();
        mutator.join().unwrap();
        let written: StoredOriginStorage = serde_json::from_slice(&reader.join().unwrap()).unwrap();
        assert_eq!(written.entries, vec![("token".into(), old)]);
        assert!(context.local_storage.is_dirty(), "a newer mutation must survive the older flush acknowledgement");
        context.save_local_storage();
        let reloaded = BrowserContext::with_storage("reloaded".into(), Some(dir.clone()));
        assert_eq!(reloaded.local_storage.get("https://app.test", "token").as_deref(), Some("latest"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn local_storage_round_trips_through_the_storage_dir() {
        let dir = temp_storage_dir("roundtrip");
        let first = BrowserContext::with_storage("profile-a".into(), Some(dir.clone()));
        first.local_storage.set("https://app.example", "token".into(), "abc".into());
        first.local_storage.set("https://app.example", "theme".into(), "dark".into());
        first.local_storage.set("https://other.example", "k".into(), "v".into());
        first.save_local_storage();

        let files: Vec<String> = std::fs::read_dir(dir.join("localStorage"))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(files.len(), 2, "one file per origin: {files:?}");

        let second = BrowserContext::with_storage("profile-b".into(), Some(dir.clone()));
        assert_eq!(
            second.local_storage.get("https://app.example", "token"),
            Some("abc".to_string())
        );
        assert_eq!(
            second.local_storage.get("https://app.example", "theme"),
            Some("dark".to_string())
        );
        assert_eq!(
            second.local_storage.get("https://other.example", "k"),
            Some("v".to_string())
        );
        // Insertion order is part of the format: Storage.key(i) depends on it.
        let keys: Vec<String> = second
            .local_storage
            .snapshot("https://app.example")
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        assert_eq!(keys, vec!["token".to_string(), "theme".to_string()]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Without --storage-dir nothing is written and nothing is loaded, and the
    /// incognito copy of a persistent context stays empty.
    #[test]
    fn local_storage_stays_in_memory_without_a_storage_dir() {
        let persistent = BrowserContext::with_storage("no-dir".into(), None);
        assert!(persistent.storage_dir.is_none());
        persistent.local_storage.set("https://app.example", "k".into(), "v".into());
        persistent.save_local_storage();
        // No directory is configured, so the write is a no-op and the entry
        // stays in this process only.
        assert!(persistent.local_storage.is_dirty());
        assert_eq!(
            persistent.local_storage.get("https://app.example", "k"),
            Some("v".to_string())
        );

        let incognito = persistent.isolated_copy("incognito".into(), false);
        assert_eq!(incognito.local_storage.get("https://app.example", "k"), None);
        // The template keeps its own entry.
        assert_eq!(
            persistent.local_storage.get("https://app.example", "k"),
            Some("v".to_string())
        );
    }

    #[test]
    fn connection_copies_isolate_live_storage_and_cannot_write_the_profile() {
        let dir = temp_storage_dir("connection-copy");
        let profile = BrowserContext::with_storage("profile".into(), Some(dir.clone()));
        assert!(profile.local_storage.load("https://app.test", vec![("seed".into(), "initial".into())]));
        let a = profile.connection_copy("a".into());
        let b = profile.connection_copy("b".into());
        assert!(a.storage_dir.is_none());
        assert!(a.local_storage.set("https://app.test", "secret".into(), "a".into()));
        assert_eq!(b.local_storage.get("https://app.test", "seed").as_deref(), Some("initial"));
        assert_eq!(b.local_storage.get("https://app.test", "secret"), None);
        assert_eq!(profile.local_storage.get("https://app.test", "secret"), None);
        assert!(!Arc::ptr_eq(&a.indexed_db, &b.indexed_db));
        assert!(!Arc::ptr_eq(&a.indexed_db, &profile.indexed_db));
        a.save_local_storage();
        assert!(!dir.join("localStorage").exists());
        let persistent = profile.isolated_copy("persistent".into(), true);
        assert!(Arc::ptr_eq(&persistent.local_storage, &profile.local_storage));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// An unchanged store must not touch the disk, or every navigation on a
    /// large profile would rewrite every origin file.
    #[test]
    fn save_local_storage_skips_untouched_origins() {
        let dir = temp_storage_dir("dirty");
        let context = BrowserContext::with_storage("dirty-check".into(), Some(dir.clone()));
        context.local_storage.set("https://app.example", "k".into(), "v".into());
        context.save_local_storage();
        let first_write = std::fs::metadata(
            dir.join("localStorage").join(format!("{}.json", storage_file_stem("https://app.example"))),
        )
        .and_then(|meta| meta.modified())
        .expect("the first write must land");
        std::thread::sleep(std::time::Duration::from_millis(1100));
        context.save_local_storage();
        let second_write = std::fs::metadata(
            dir.join("localStorage").join(format!("{}.json", storage_file_stem("https://app.example"))),
        )
        .and_then(|meta| meta.modified())
        .expect("the file must still exist");
        assert_eq!(
            first_write, second_write,
            "an unchanged store must not be rewritten"
        );

        // A write to one origin must leave another origin's file alone.
        context.local_storage.set("https://other.example", "x".into(), "y".into());
        context.save_local_storage();
        let other_path = dir.join("localStorage").join(format!(
            "{}.json",
            storage_file_stem("https://other.example")
        ));
        let other_first = std::fs::metadata(&other_path).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        context.local_storage.set("https://app.example", "k2".into(), "v2".into());
        context.save_local_storage();
        let other_second = std::fs::metadata(&other_path).unwrap().modified().unwrap();
        assert_eq!(other_first, other_second, "an untouched origin must not be rewritten");

        // Clearing an origin removes its file instead of leaving it behind for
        // the next load to resurrect.
        context.local_storage.clear("https://other.example");
        context.save_local_storage();
        assert!(!other_path.exists(), "a cleared origin must not keep its file");
        let after_clear =
            BrowserContext::with_storage("dirty-check-3".into(), Some(dir.clone()));
        assert_eq!(after_clear.local_storage.get("https://other.example", "x"), None);

        let reloaded = BrowserContext::with_storage("dirty-check-2".into(), Some(dir.clone()));
        assert_eq!(
            reloaded.local_storage.get("https://app.example", "k2"),
            Some("v2".to_string())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn isolated_copy_does_not_share_mutable_network_state() {
        let source = BrowserContext::with_full_options(
            "source".to_string(),
            None,
            false,
            Some("Template-UA/1.0".to_string()),
        );
        source.cookie_jar.set_cookie("sid=source", &url::Url::parse("https://example.com").unwrap());

        let persistent = source.isolated_copy("persistent".to_string(), true);
        let incognito = source.isolated_copy("incognito".to_string(), false);

        assert_eq!(persistent.cookie_jar.get_all_cookies().len(), 1);
        assert!(incognito.cookie_jar.get_all_cookies().is_empty());
        assert!(persistent
            .cookie_jar
            .get_cookie_header(&url::Url::parse("https://sub.example.com").unwrap())
            .is_empty());
        persistent.cookie_jar.clear();
        persistent.http_client.set_user_agent("Changed-UA/2.0").await;

        assert_eq!(source.cookie_jar.get_all_cookies().len(), 1);
        assert_eq!(source.http_client.user_agent.read().await.as_str(), "Template-UA/1.0");
    }

    const IDB_ORIGIN: &str = "https://idb.test";

    /// Drive the context's IndexedDB through a real page runtime.
    async fn run_idb(context: &BrowserContext, script: &str) -> serde_json::Value {
        let mut rt = obscura_js::runtime::ObscuraJsRuntime::new();
        rt.set_indexed_db(context.indexed_db.clone());
        rt.set_dom(obscura_dom::parse_html("<!doctype html><body></body>"));
        rt.set_url("https://idb.test/");
        rt.run_page_init();
        rt.execute_script("idb-profile", &format!(r#"
            globalThis.idbResult = null;
            const request = r => new Promise((resolve, reject) => {{
                r.onsuccess = () => resolve(r.result);
                r.onerror = () => reject(r.error);
            }});
            const open = (name, version) => new Promise((resolve, reject) => {{
                const r = indexedDB.open(name, version);
                r.onupgradeneeded = () => {{ if (!r.result.objectStoreNames.contains('items')) r.result.createObjectStore('items'); }};
                r.onsuccess = () => resolve(r.result);
                r.onerror = () => reject(r.error);
            }});
            (async () => {{ {script} }})().then(
                value => idbResult = value,
                error => idbResult = {{error:error.name, message:error.message}}
            );
        "#)).unwrap();
        rt.run_event_loop_bounded(1000).await.unwrap();
        rt.evaluate("idbResult").unwrap()
    }

    const WRITE_ITEM: &str = r#"
        const db = await open('app', 2);
        const tx = db.transaction('items', 'readwrite');
        const done = new Promise(resolve => { tx.oncomplete = resolve; });
        tx.objectStore('items').put({token:'abc'}, 'session');
        await done; db.close(); return 'written';
    "#;
    const READ_ITEM: &str = r#"
        const db = await open('app');
        const value = await request(db.transaction('items').objectStore('items').get('session'));
        return {version:db.version, value};
    "#;

    #[tokio::test(flavor = "current_thread")]
    async fn indexed_db_round_trips_through_the_storage_dir() {
        let dir = temp_storage_dir("idb-roundtrip");
        let first = BrowserContext::with_storage("idb-a".into(), Some(dir.clone()));
        assert_eq!(run_idb(&first, WRITE_ITEM).await, serde_json::json!("written"));
        first.save_indexed_db();

        let files: Vec<_> = std::fs::read_dir(dir.join("indexedDB")).unwrap().flatten().collect();
        assert_eq!(files.len(), 1, "one file per origin");
        let name = files[0].file_name().to_string_lossy().to_string();
        assert_eq!(name, format!("{}.json", storage_file_stem(IDB_ORIGIN)));
        let stored: serde_json::Value = serde_json::from_slice(&std::fs::read(files[0].path()).unwrap()).unwrap();
        assert_eq!(stored["origin"], IDB_ORIGIN);

        let second = BrowserContext::with_storage("idb-b".into(), Some(dir.clone()));
        assert_eq!(
            run_idb(&second, READ_ITEM).await,
            serde_json::json!({"version":2,"value":{"token":"abc"}})
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn indexed_db_stays_in_memory_without_a_storage_dir() {
        let context = BrowserContext::with_storage("idb-none".into(), None);
        assert_eq!(run_idb(&context, WRITE_ITEM).await, serde_json::json!("written"));
        context.save_indexed_db();
        context.save_storage();
        assert!(context.indexed_db.is_dirty(), "nothing was written, so the change is still pending");
        let fresh = BrowserContext::with_storage("idb-none-2".into(), None);
        assert_eq!(run_idb(&fresh, READ_ITEM).await["version"], 1, "a new context starts empty");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn corrupt_indexed_db_files_are_ignored_and_valid_ones_still_load() {
        let dir = temp_storage_dir("idb-corrupt");
        let first = BrowserContext::with_storage("idb-seed".into(), Some(dir.clone()));
        run_idb(&first, WRITE_ITEM).await;
        first.save_indexed_db();
        let root = dir.join("indexedDB");
        std::fs::write(root.join("broken-0000000000000000.json"), b"{not json").unwrap();
        std::fs::write(root.join("empty-0000000000000001.json"), b"").unwrap();
        std::fs::write(
            root.join("wrong-origin-0000000000000002.json"),
            br#"{"origin":"null","databases":[{"name":"x","version":1,"schema":[],"records":{}}]}"#,
        ).unwrap();
        std::fs::write(
            root.join("wrong-shape-0000000000000003.json"),
            br#"{"origin":"https://other.test","databases":"nope"}"#,
        ).unwrap();

        let second = BrowserContext::with_storage("idb-reload".into(), Some(dir.clone()));
        assert_eq!(
            run_idb(&second, READ_ITEM).await,
            serde_json::json!({"version":2,"value":{"token":"abc"}})
        );
        assert!(!second.indexed_db.is_dirty(), "loading must not mark the profile dirty");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn indexed_db_deleting_every_database_removes_the_origin_file() {
        let dir = temp_storage_dir("idb-delete");
        let context = BrowserContext::with_storage("idb-del".into(), Some(dir.clone()));
        run_idb(&context, WRITE_ITEM).await;
        context.save_indexed_db();
        let file = dir.join("indexedDB").join(format!("{}.json", storage_file_stem(IDB_ORIGIN)));
        assert!(file.is_file());
        run_idb(&context, "await new Promise(r => { indexedDB.deleteDatabase('app').onsuccess = r; }); return 1;").await;
        context.save_indexed_db();
        assert!(!file.exists(), "a restart must not resurrect a deleted database");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn indexed_db_profile_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_storage_dir("idb-private").join("profile");
        let context = BrowserContext::with_storage("idb-priv".into(), Some(dir.clone()));
        run_idb(&context, WRITE_ITEM).await;
        context.save_indexed_db();
        let mode = std::fs::metadata(dir.join("indexedDB")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn indexed_db_connection_copy_starts_from_the_profile_and_merges_back() {
        let dir = temp_storage_dir("idb-connection");
        let profile = BrowserContext::with_storage("idb-profile".into(), Some(dir.clone()));
        run_idb(&profile, WRITE_ITEM).await;
        let connection = profile.connection_copy("conn".into());
        assert!(!Arc::ptr_eq(&connection.indexed_db, &profile.indexed_db));
        assert_eq!(run_idb(&connection, READ_ITEM).await["value"], serde_json::json!({"token":"abc"}));
        run_idb(&connection, r#"
            const db = await open('app');
            const tx = db.transaction('items', 'readwrite');
            const done = new Promise(resolve => { tx.oncomplete = resolve; });
            tx.objectStore('items').put({token:'rotated'}, 'session');
            await done; db.close(); return 1;
        "#).await;
        assert_eq!(run_idb(&profile, READ_ITEM).await["value"], serde_json::json!({"token":"abc"}));
        assert!(profile.indexed_db.merge_changes(&connection.indexed_db));
        profile.save_indexed_db();
        let reloaded = BrowserContext::with_storage("idb-reloaded".into(), Some(dir.clone()));
        assert_eq!(run_idb(&reloaded, READ_ITEM).await["value"], serde_json::json!({"token":"rotated"}));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
