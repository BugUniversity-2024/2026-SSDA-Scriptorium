//! Content-addressed object store for file contents.
//!
//! Every version of every file is one immutable object named by the SHA-256 of its bytes and
//! stored at `<root>/<first two hex digits>/<remaining 62>`. The database keeps only the hash, so
//! working-copy rows and revision rows point at objects, and identical contents are stored once.
//! Objects are written before the database row that refers to them (a crash leaves at most an
//! unreferenced object) and are never modified; [`collect_garbage`] removes the unreferenced ones.

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use sea_orm::{ConnectionTrait, EntityTrait, QuerySelect};

use super::entity::{project_file, revision_file};
use super::{ModelError, ModelResult, sha256_hex};

/// The object store rooted at one directory.
#[derive(Debug, Clone)]
pub struct ObjectStore {
    root: PathBuf,
}

impl ObjectStore {
    /// A store rooted at `root`; the directory is created on the first write.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The store's root directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path_of(&self, sha256: &str) -> ModelResult<PathBuf> {
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ModelError::Storage(std::io::Error::new(
                ErrorKind::InvalidInput,
                format!("not an object name: {sha256}"),
            )));
        }
        Ok(self.root.join(&sha256[..2]).join(&sha256[2..]))
    }

    /// Stores `bytes` and returns their SHA-256. Storing the same bytes again is a no-op.
    ///
    /// # Errors
    ///
    /// Returns a storage error when the object cannot be written.
    pub async fn put(&self, bytes: &[u8]) -> ModelResult<String> {
        let sha256 = sha256_hex(bytes);
        let path = self.path_of(&sha256)?;
        if tokio::fs::try_exists(&path).await? {
            return Ok(sha256);
        }
        let dir = path.parent().unwrap_or(&self.root).to_path_buf();
        tokio::fs::create_dir_all(&dir).await?;
        // Write a private temporary file, then rename: readers never see a partial object.
        let temp = dir.join(format!(
            ".tmp-{}-{}",
            &sha256[2..10],
            aster_forge_utils::id::new_short_token()
        ));
        tokio::fs::write(&temp, bytes).await?;
        if let Err(error) = tokio::fs::rename(&temp, &path).await {
            let _ = tokio::fs::remove_file(&temp).await;
            return Err(error.into());
        }
        Ok(sha256)
    }

    /// Stores UTF-8 text.
    ///
    /// # Errors
    ///
    /// Returns a storage error when the object cannot be written.
    pub async fn put_text(&self, text: &str) -> ModelResult<String> {
        self.put(text.as_bytes()).await
    }

    /// Reads an object.
    ///
    /// # Errors
    ///
    /// Returns [`ModelError::NotFound`] for a missing object, or a storage error.
    pub async fn get(&self, sha256: &str) -> ModelResult<Vec<u8>> {
        match tokio::fs::read(self.path_of(sha256)?).await {
            Ok(bytes) => Ok(bytes),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                Err(ModelError::NotFound("file content"))
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Reads an object as text. Contents are stored from `&str`, so they are valid UTF-8.
    ///
    /// # Errors
    ///
    /// Returns [`ModelError::NotFound`] for a missing object, or a storage error.
    pub async fn get_text(&self, sha256: &str) -> ModelResult<String> {
        String::from_utf8(self.get(sha256).await?).map_err(|_| {
            ModelError::Storage(std::io::Error::new(
                ErrorKind::InvalidData,
                format!("object {sha256} is not UTF-8"),
            ))
        })
    }

    /// Copies an object to `target` (used to lay out a build workspace).
    ///
    /// # Errors
    ///
    /// Returns a storage error.
    pub async fn copy_to(&self, sha256: &str, target: &Path) -> ModelResult<()> {
        tokio::fs::copy(self.path_of(sha256)?, target).await?;
        Ok(())
    }

    /// All object names with their modification time.
    async fn list(&self) -> ModelResult<Vec<(String, SystemTime)>> {
        let mut out = Vec::new();
        let mut shards = match tokio::fs::read_dir(&self.root).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(out),
            Err(error) => return Err(error.into()),
        };
        while let Some(shard) = shards.next_entry().await? {
            let prefix = shard.file_name().to_string_lossy().into_owned();
            if prefix.len() != 2 || !shard.file_type().await?.is_dir() {
                continue;
            }
            let mut objects = tokio::fs::read_dir(shard.path()).await?;
            while let Some(object) = objects.next_entry().await? {
                let rest = object.file_name().to_string_lossy().into_owned();
                let modified = object.metadata().await?.modified()?;
                out.push((format!("{prefix}{rest}"), modified));
            }
        }
        Ok(out)
    }
}

/// What a garbage collection removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GarbageReport {
    /// Objects still referenced, or too young to judge.
    pub kept: usize,
    /// Objects deleted.
    pub removed: usize,
}

/// Deletes objects that no working-copy file and no revision refers to. Objects younger than
/// `grace` are kept, because a save writes its object before the row that refers to it.
/// Abandoned temporary files older than `grace` are removed too.
///
/// # Errors
///
/// Returns a database or storage error.
pub async fn collect_garbage<C: ConnectionTrait>(
    db: &C,
    store: &ObjectStore,
    grace: Duration,
) -> ModelResult<GarbageReport> {
    let mut live: HashSet<String> = project_file::Entity::find()
        .select_only()
        .column(project_file::Column::Sha256)
        .into_tuple::<String>()
        .all(db)
        .await?
        .into_iter()
        .collect();
    live.extend(
        revision_file::Entity::find()
            .select_only()
            .column(revision_file::Column::Sha256)
            .into_tuple::<String>()
            .all(db)
            .await?,
    );
    let mut report = GarbageReport::default();
    for (name, modified) in store.list().await? {
        // Age comes from the file's own timestamp; a clock step backwards only delays deletion.
        let age = modified.elapsed().unwrap_or_default();
        let referenced = live.contains(&name);
        if referenced || age < grace {
            report.kept += 1;
            continue;
        }
        let path = store.root.join(&name[..2]).join(&name[2..]);
        match tokio::fs::remove_file(&path).await {
            Ok(()) => report.removed += 1,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn objects_are_content_addressed_and_written_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = ObjectStore::new(dir.path().join("objects"));
        let a = store.put_text("hello").await.unwrap();
        assert_eq!(a, sha256_hex(b"hello"));
        assert_eq!(store.put_text("hello").await.unwrap(), a);
        assert_eq!(store.get_text(&a).await.unwrap(), "hello");
        assert!(
            dir.path()
                .join("objects")
                .join(&a[..2])
                .join(&a[2..])
                .is_file()
        );
        assert!(matches!(
            store.get(&sha256_hex(b"missing")).await,
            Err(ModelError::NotFound(_))
        ));
        assert!(
            store.get("../../etc/passwd").await.is_err(),
            "names are validated"
        );
    }
}
