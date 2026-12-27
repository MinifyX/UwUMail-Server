use std::fmt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::{Result, Store, StoreError, now};

/// SHA-256 of a blob's content, hex encoded.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BlobHash(pub(crate) String);

impl BlobHash {
    pub fn of(bytes: &[u8]) -> BlobHash {
        BlobHash(hex::encode(Sha256::digest(bytes)))
    }

    pub fn parse(value: &str) -> Result<BlobHash> {
        if value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
            Ok(BlobHash(value.to_owned()))
        } else {
            Err(StoreError::Invalid(format!("'{value}' is not a blob id")))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BlobHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// While it lives, unreferenced blobs are not deleted.
pub struct BlobCleanupPause(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl Drop for BlobCleanupPause {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Every blob a database copy ([`Store::snapshot_database`]) refers to, with its size.
pub fn snapshot_blobs(copy: &Path) -> Result<Vec<(BlobHash, u64)>> {
    let conn = rusqlite::Connection::open_with_flags(copy, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    referenced(&conn)
}

fn referenced(conn: &rusqlite::Connection) -> Result<Vec<(BlobHash, u64)>> {
    let mut stmt = conn.prepare("SELECT hash, size FROM blobs WHERE refs > 0 ORDER BY hash")?;
    let rows = stmt.query_map([], |row| Ok((BlobHash(row.get(0)?), row.get::<_, i64>(1)?.max(0) as u64)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// How old a file nothing knows must be before it is an orphan and not one just being written.
const ORPHAN_SECS: u64 = 24 * 3600;

fn older_than(meta: &std::fs::Metadata, secs: u64) -> bool {
    meta.modified().ok().and_then(|at| at.elapsed().ok()).is_some_and(|age| age.as_secs() >= secs)
}

/// Makes the entries of a directory last over a power cut.
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    // Windows cannot open a directory as a file.
    if cfg!(unix) { std::fs::File::open(dir)?.sync_all() } else { Ok(()) }
}

/// Writes a blob so that it is there, whole, once this returns, also after a power cut.
fn write_durably(root: &Path, tmp: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::File::create(tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    let parent = path.parent().expect("blob paths have a parent");
    if !parent.exists() {
        std::fs::create_dir_all(parent)?;
        sync_dir(root)?;
        sync_dir(parent.parent().unwrap_or(root))?;
    }
    std::fs::rename(tmp, path)?;
    sync_dir(parent)
}

pub(crate) struct BlobStore {
    root: PathBuf,
}

impl BlobStore {
    pub async fn open(root: PathBuf) -> Result<BlobStore> {
        let tmp = root.join("tmp");
        tokio::fs::create_dir_all(&tmp).await?;
        // What a crash left half written. Not newer files: a command may open the store while the
        // server runs.
        let mut entries = tokio::fs::read_dir(&tmp).await?;
        while let Some(entry) = entries.next_entry().await? {
            if entry.metadata().await.is_ok_and(|meta| older_than(&meta, 3600)) {
                let _ = tokio::fs::remove_file(entry.path()).await;
            }
        }
        Ok(BlobStore { root })
    }

    fn path(&self, hash: &BlobHash) -> PathBuf {
        let h = hash.as_str();
        self.root.join(&h[0..2]).join(&h[2..4]).join(h)
    }

    /// Writes the bytes unless a blob with the same content already exists. One cut short (a full
    /// disk, a power cut) is written again.
    pub async fn put(&self, bytes: &[u8]) -> Result<BlobHash> {
        let hash = BlobHash::of(bytes);
        let path = self.path(&hash);
        let size = bytes.len() as u64;
        if tokio::fs::metadata(&path).await.is_ok_and(|meta| meta.len() == size) {
            return Ok(hash);
        }
        let tmp = self.root.join("tmp").join(hex::encode(crate::random_bytes::<12>()));
        let (root, target, writing, bytes) = (self.root.clone(), path.clone(), tmp.clone(), bytes.to_vec());
        let written = tokio::task::spawn_blocking(move || write_durably(&root, &writing, &target, &bytes))
            .await
            .map_err(|err| StoreError::Internal(err.to_string()))?;
        if let Err(err) = written {
            let _ = tokio::fs::remove_file(&tmp).await;
            // Another writer may have stored the same content in the meantime.
            if !tokio::fs::metadata(&path).await.is_ok_and(|meta| meta.len() == size) {
                return Err(err.into());
            }
        }
        Ok(hash)
    }

    /// Files named like a blob that have been there for a while.
    fn settled(root: &Path) -> std::io::Result<Vec<BlobHash>> {
        let mut found = Vec::new();
        let mut open = vec![root.to_owned()];
        while let Some(dir) = open.pop() {
            for entry in std::fs::read_dir(dir)? {
                let entry = entry?;
                let meta = entry.metadata()?;
                if meta.is_dir() {
                    open.push(entry.path());
                } else if older_than(&meta, ORPHAN_SECS)
                    && let Ok(hash) = BlobHash::parse(&entry.file_name().to_string_lossy())
                {
                    found.push(hash);
                }
            }
        }
        Ok(found)
    }

    pub async fn get(&self, hash: &BlobHash) -> Result<Vec<u8>> {
        match tokio::fs::read(self.path(hash)).await {
            Ok(bytes) => Ok(bytes),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(StoreError::NotFound(format!("blob {hash}"))),
            Err(err) => Err(err.into()),
        }
    }

    /// At most the first `limit` bytes.
    pub async fn get_prefix(&self, hash: &BlobHash, limit: usize) -> Result<Vec<u8>> {
        use tokio::io::AsyncReadExt;
        let file = match tokio::fs::File::open(self.path(hash)).await {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(StoreError::NotFound(format!("blob {hash}")));
            }
            Err(err) => return Err(err.into()),
        };
        let mut bytes = Vec::with_capacity(limit.min(64 * 1024));
        file.take(limit as u64).read_to_end(&mut bytes).await?;
        Ok(bytes)
    }

    pub async fn delete(&self, hash: &BlobHash) -> Result<()> {
        match tokio::fs::remove_file(self.path(hash)).await {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }
}

impl Store {
    /// Stores raw bytes and registers the blob so it can be referenced.
    pub(crate) async fn put_blob(&self, bytes: &[u8]) -> Result<BlobHash> {
        // Garbage collection takes the write side, so it never removes a blob between these two steps.
        let _guard = self.inner.blob_lock.read().await;
        let hash = self.inner.blobs.put(bytes).await?;
        let (key, size) = (hash.as_str().to_owned(), bytes.len() as i64);
        self.write(move |tx| {
            tx.execute(
                "INSERT INTO blobs (hash, size, refs, created_at) VALUES (?1, ?2, 0, ?3) ON CONFLICT (hash) DO UPDATE SET created_at = excluded.created_at",
                rusqlite::params![key, size, now()],
            )?;
            Ok(())
        })
        .await?;
        Ok(hash)
    }

    pub async fn blob(&self, hash: &BlobHash) -> Result<Vec<u8>> {
        self.inner.blobs.get(hash).await
    }

    /// At most the first `limit` bytes of a blob, e.g. a message's header block, without reading
    /// the rest (security-audit-0.51.0 SL-3).
    pub async fn blob_prefix(&self, hash: &BlobHash, limit: usize) -> Result<Vec<u8>> {
        self.inner.blobs.get_prefix(hash, limit).await
    }

    /// The size of a stored blob, without reading it.
    pub async fn blob_size(&self, hash: &BlobHash) -> Result<Option<u64>> {
        use rusqlite::OptionalExtension;
        let key = hash.as_str().to_owned();
        self.read(move |conn| {
            Ok(conn
                .query_row("SELECT size FROM blobs WHERE hash = ?1", [key], |row| row.get::<_, i64>(0))
                .optional()?
                .map(|size| size.max(0) as u64))
        })
        .await
    }

    /// Every blob something refers to right now, with its size.
    #[cfg(test)]
    pub(crate) async fn blob_hashes(&self) -> Result<Vec<(BlobHash, u64)>> {
        self.read(referenced).await
    }

    /// Keeps blobs on disk until the returned guard is dropped, so a backup can read every blob its
    /// database copy refers to.
    pub fn pause_blob_cleanup(&self) -> BlobCleanupPause {
        self.inner.blob_cleanup_paused.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        BlobCleanupPause(self.inner.blob_cleanup_paused.clone())
    }

    /// A consistent copy of the database at `path`, taken while mail keeps arriving.
    pub async fn snapshot_database(&self, path: PathBuf) -> Result<()> {
        let _ = tokio::fs::remove_file(&path).await;
        self.read(move |conn| {
            conn.execute("VACUUM INTO ?1", [path.to_string_lossy().as_ref()])?;
            Ok(())
        })
        .await
    }

    /// Deletes blobs nothing refers to anymore. Blobs younger than `min_age_secs`
    /// are kept because a write that references them may still be in flight.
    pub async fn collect_garbage(&self, min_age_secs: i64) -> Result<usize> {
        if self.blob_cleanup_paused() {
            return Ok(0);
        }
        let _guard = self.inner.blob_lock.write().await;
        let cutoff = now() - min_age_secs;
        let store = self.clone();
        let hashes: Vec<String> = self
            .write(move |tx| {
                // Again, now that this holds the writer: a backup may have started while it waited.
                if store.blob_cleanup_paused() {
                    return Ok(Vec::new());
                }
                tx.execute("DELETE FROM uploads WHERE created_at <= ?1", [now() - crate::UPLOAD_LIFETIME_SECS])?;
                // Old refused mails let go of the copies they kept for sending again.
                tx.execute("DELETE FROM refused_deliveries WHERE at < ?1", [now() - crate::queue::REFUSED_KEPT_SECS])?;
                let mut stmt = tx.prepare("DELETE FROM blobs WHERE refs <= 0 AND created_at <= ?1 RETURNING hash")?;
                let rows = stmt.query_map([cutoff], |row| row.get(0))?.collect::<Result<Vec<String>, _>>()?;
                Ok(rows)
            })
            .await?;
        for hash in &hashes {
            self.delete_blob_file(&BlobHash(hash.clone())).await;
        }
        Ok(hashes.len())
    }

    fn blob_cleanup_paused(&self) -> bool {
        self.inner.blob_cleanup_paused.load(std::sync::atomic::Ordering::SeqCst) > 0
    }

    /// Deletes a blob's file; one that cannot be deleted is left to [`Store::sweep_orphan_blobs`].
    async fn delete_blob_file(&self, hash: &BlobHash) -> bool {
        match self.inner.blobs.delete(hash).await {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!(%err, %hash, "a message file could not be deleted");
                false
            }
        }
    }

    /// Deletes blob files the database does not know: a crash between writing the file and its row,
    /// or a deletion that failed. Reads the whole blob directory, so run it rarely.
    pub async fn sweep_orphan_blobs(&self) -> Result<usize> {
        let root = self.inner.blobs.root.clone();
        let found = tokio::task::spawn_blocking(move || BlobStore::settled(&root))
            .await
            .map_err(|err| StoreError::Internal(err.to_string()))??;
        let mut removed = 0;
        for chunk in found.chunks(500) {
            let _guard = self.inner.blob_lock.write().await;
            if self.blob_cleanup_paused() {
                break;
            }
            let chunk = chunk.to_vec();
            let orphans: Vec<BlobHash> = self
                .read(move |conn| {
                    let mut stmt = conn.prepare("SELECT 1 FROM blobs WHERE hash = ?1")?;
                    let mut orphans = Vec::new();
                    for hash in chunk {
                        if !stmt.exists([hash.as_str()])? {
                            orphans.push(hash);
                        }
                    }
                    Ok(orphans)
                })
                .await?;
            for hash in &orphans {
                removed += usize::from(self.delete_blob_file(hash).await);
            }
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// security-audit-0.51.0 SL-3: the header block of a mail is read without the rest.
    #[tokio::test]
    async fn a_prefix_is_read_without_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::open(dir.path().to_path_buf()).await.unwrap();
        let bytes = vec![b'x'; 200_000];
        let hash = blobs.put(&bytes).await.unwrap();
        assert_eq!(blobs.get_prefix(&hash, 1024).await.unwrap(), &bytes[..1024]);
        assert_eq!(blobs.get_prefix(&hash, 1_000_000).await.unwrap(), bytes);
        let missing = BlobHash::of(b"nothing");
        assert!(matches!(blobs.get_prefix(&missing, 10).await, Err(StoreError::NotFound(_))));
    }

    fn age(path: &Path, secs: u64) {
        let at = std::time::SystemTime::now() - std::time::Duration::from_secs(secs);
        std::fs::File::options().write(true).open(path).unwrap().set_modified(at).unwrap();
    }

    #[tokio::test]
    async fn a_blob_cut_short_is_written_again_and_old_temp_files_go() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::open(dir.path().to_path_buf()).await.unwrap();
        let hash = blobs.put(b"a whole mail").await.unwrap();
        std::fs::write(blobs.path(&hash), b"a who").unwrap();
        blobs.put(b"a whole mail").await.unwrap();
        assert_eq!(blobs.get(&hash).await.unwrap(), b"a whole mail");
        assert_eq!(std::fs::read_dir(dir.path().join("tmp")).unwrap().count(), 0);

        let (left, fresh) = (dir.path().join("tmp/left"), dir.path().join("tmp/fresh"));
        std::fs::write(&left, b"x").unwrap();
        std::fs::write(&fresh, b"x").unwrap();
        age(&left, 7200);
        BlobStore::open(dir.path().to_path_buf()).await.unwrap();
        assert!(!left.exists() && fresh.exists());
    }

    #[tokio::test]
    async fn files_without_a_row_go_once_they_are_old() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let known = store.put_blob(b"known").await.unwrap();
        let orphan = store.inner.blobs.put(b"orphan").await.unwrap();
        let fresh = store.inner.blobs.put(b"fresh").await.unwrap();
        for hash in [&known, &orphan] {
            age(&store.inner.blobs.path(hash), ORPHAN_SECS + 60);
        }
        let pause = store.pause_blob_cleanup();
        assert_eq!(store.sweep_orphan_blobs().await.unwrap(), 0, "a backup is reading");
        assert_eq!(store.collect_garbage(-1).await.unwrap(), 0);
        drop(pause);
        assert_eq!(store.sweep_orphan_blobs().await.unwrap(), 1);
        assert!(store.blob(&orphan).await.is_err());
        assert!(store.blob(&known).await.is_ok() && store.blob(&fresh).await.is_ok());
    }

    /// A backup reads its blob list from the copy: a mail deleted after the copy was taken is still in
    /// it, and its file stays while the backup runs.
    #[tokio::test]
    async fn the_copys_blobs_are_the_ones_at_the_time_of_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let hash = store.put_blob(b"mail").await.unwrap();
        let refs = |refs: i64| {
            let store = store.clone();
            async move { store.write(move |tx| Ok(tx.execute("UPDATE blobs SET refs = ?1", [refs])?)).await.unwrap() }
        };
        refs(1).await;
        let pause = store.pause_blob_cleanup();
        let copy = dir.path().join("copy.db");
        store.snapshot_database(copy.clone()).await.unwrap();
        refs(0).await;
        store.collect_garbage(-1).await.unwrap();
        assert!(store.blob_hashes().await.unwrap().is_empty());
        assert_eq!(snapshot_blobs(&copy).unwrap(), vec![(hash.clone(), 4)]);
        assert!(store.blob(&hash).await.is_ok(), "kept while the backup runs");
        drop(pause);
        assert_eq!(store.collect_garbage(-1).await.unwrap(), 1);
    }
}
