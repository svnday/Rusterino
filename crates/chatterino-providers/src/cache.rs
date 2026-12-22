//! The disk cache for images and other GET requests that ask for it.
//!
//! Ported from `NetworkRequest::cache()`: `loadCached` in
//! `common/network/NetworkPrivate.cpp`, `NetworkTask::writeToCache` and
//! `NetworkData::getHash`, plus `clearCache` in `RunGui.cpp`. A response is
//! stored as one file named after the SHA-256 of the URL and the request's
//! header names, so a cached URL is never downloaded again; files unused
//! for 14 days are deleted.
//!
//! The file names are the C++ ones byte for byte, so the cache folder of an
//! installed C++ Chatterino can be read as a second, read-only cache.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

use crate::{FetchError, resolve_url, site_badges};

/// `clearCache`: files whose last change is older than this are deleted.
pub const MAX_AGE: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// `NetworkData::getHash`: SHA-256 over the URL followed by the raw header
/// names (not values). Every C++ request has exactly one header,
/// `User-Agent`, set by `NetworkRequest::initializeDefaultValues`.
pub fn cache_key(url: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(url.as_bytes());
    hash.update(b"User-Agent");
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Where cached responses live.
#[derive(Debug, Clone)]
pub struct DiskCache {
    /// Read and written.
    dir: PathBuf,
    /// Only read: the C++ Chatterino's cache, when it has one.
    fallback: Option<PathBuf>,
}

/// Where a response came from, for logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Disk,
    Network,
}

impl DiskCache {
    pub fn new(dir: PathBuf, fallback: Option<PathBuf>) -> Self {
        let fallback = fallback.filter(|f| f.is_dir() && *f != dir);
        Self { dir, fallback }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// `loadCached`: the cached body if there is one, otherwise a download
    /// that is then written to the cache. The app's own [`site_badges`]
    /// aren't downloaded.
    pub async fn get(
        &self,
        client: &reqwest::Client,
        url: &str,
    ) -> Result<(Vec<u8>, Source), FetchError> {
        if let Some(bytes) = site_badges::image(url) {
            return Ok((bytes.to_vec(), Source::Disk));
        }
        let key = cache_key(url);
        let paths: Vec<PathBuf> = std::iter::once(&self.dir)
            .chain(&self.fallback)
            .map(|d| d.join(&key))
            .collect();
        let cached = tokio::task::spawn_blocking(move || {
            paths
                .iter()
                .find_map(|p| std::fs::read(p).ok().filter(|b| !b.is_empty()))
        })
        .await
        .ok()
        .flatten();
        if let Some(bytes) = cached {
            tracing::trace!(%url, "[CACHED] 200");
            return Ok((bytes, Source::Disk));
        }

        let response = client.get(resolve_url(url)).send().await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(FetchError::NotFound);
        }
        let bytes = response.error_for_status()?.bytes().await?.to_vec();
        // `writeToCache`, off the async threads; a failed write is ignored.
        let path = self.dir.join(&key);
        let body = bytes.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(err) = std::fs::write(&path, body) {
                tracing::debug!(path = %path.display(), %err, "cache write failed");
            }
        });
        Ok((bytes, Source::Network))
    }

    /// `clearCache`: deletes files older than [`MAX_AGE`] from the cache
    /// folder (never the read-only fallback). Returns how many were deleted.
    pub fn remove_old(&self) -> usize {
        remove_older_than(&self.dir, MAX_AGE)
    }

    /// The settings page's "Clear Cache" button: deletes every file.
    pub fn clear(&self) -> std::io::Result<()> {
        if self.dir.exists() {
            std::fs::remove_dir_all(&self.dir)?;
        }
        std::fs::create_dir_all(&self.dir)
    }
}

/// Deletes files in `dir` (not subfolders) last modified more than `age`
/// ago.
pub fn remove_older_than(dir: &Path, age: Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut deleted = 0;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let old = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|d| d > age);
        if meta.is_file() && old && std::fs::remove_file(entry.path()).is_ok() {
            deleted += 1;
        }
    }
    tracing::debug!(deleted, dir = %dir.display(), "deleted old cache files");
    deleted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_matches_cpp() {
        // QCryptographicHash::hash(url + "User-Agent", Sha256).toHex(),
        // which is how the C++ app names the file.
        assert_eq!(
            cache_key("https://cdn.7tv.app/emote/1/1x.webp"),
            "c000843f2669309bd58d01ea6afa051647d97c98479ebb8f37f2ccf55a0f11c6"
        );
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("c2-cache-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn reads_cache_then_fallback_before_network() {
        let dir = temp("read");
        let fallback = temp("fallback");
        let cache = DiskCache::new(dir.clone(), Some(fallback.clone()));
        // No server listens here; a network request would fail.
        let client = crate::http_client();
        let url = "http://127.0.0.1:9/a.png";
        assert!(cache.get(&client, url).await.is_err());

        std::fs::write(fallback.join(cache_key(url)), b"old").unwrap();
        let (bytes, source) = cache.get(&client, url).await.unwrap();
        assert_eq!((bytes.as_slice(), source), (&b"old"[..], Source::Disk));

        std::fs::write(dir.join(cache_key(url)), b"new").unwrap();
        assert_eq!(cache.get(&client, url).await.unwrap().0, b"new");
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(fallback);
    }

    #[test]
    fn removes_only_old_files() {
        let dir = temp("old");
        std::fs::write(dir.join("a"), b"x").unwrap();
        assert_eq!(remove_older_than(&dir, Duration::from_secs(3600)), 0);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(remove_older_than(&dir, Duration::from_millis(1)), 1);
        assert!(!dir.join("a").exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
