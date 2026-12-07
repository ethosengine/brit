//! `LocalObjectStore` — stores ContentNodes as canonical DAG-CBOR files under
//! `.git/brit/objects/`, addressed by their BritCid.

use std::{fs, io::Write, path::PathBuf};

use crate::engine::{cid::BritCid, content_node::ContentNode};

/// Filesystem-backed content-addressed store.
pub struct LocalObjectStore {
    base_dir: PathBuf,
}

impl LocalObjectStore {
    /// Create a store rooted at the given directory.
    pub fn new(base_dir: PathBuf) -> Self {
        Self { base_dir }
    }

    /// Create a store for a git repo by locating `.git/brit/objects/`.
    pub fn for_git_dir(git_dir: &std::path::Path) -> Self {
        Self::new(git_dir.join("brit").join("objects"))
    }

    /// Store a ContentNode. Returns its CID. Idempotent.
    pub fn put<T: ContentNode>(&self, node: &T) -> Result<BritCid, ObjectStoreError> {
        let bytes = node
            .canonical_bytes()
            .map_err(|e| ObjectStoreError::Serialize(e.to_string()))?;
        let cid = BritCid::compute(&bytes);
        fs::create_dir_all(&self.base_dir).map_err(ObjectStoreError::Io)?;
        let name = cid.to_string();
        let path = self.base_dir.join(&name);
        // Close the temporary file before publishing. On Windows, an open handle can
        // prevent another founder from renaming or reading the same destination.
        let mut temp = tempfile::NamedTempFile::new_in(&self.base_dir)?;
        temp.write_all(&bytes)?;
        if let Err(err) = temp.into_temp_path().persist_noclobber(&path) {
            let existing = fs::symlink_metadata(&path).map_err(|_| ObjectStoreError::Io(err.error))?;
            if existing.is_file()
                && existing.len() == bytes.len() as u64
                && fs::read(&path).is_ok_and(|old| old == bytes)
            {
                return Ok(cid);
            }
            // Preserve put's repair of an incorrect object or symlink. An occupied directory
            // still fails the atomic replacement.
            err.path.persist(&path).map_err(|e| ObjectStoreError::Io(e.error))?;
        }
        Ok(cid)
    }

    /// Retrieve a ContentNode by CID.
    ///
    /// The file name is only an index: the bytes read are hashed, and bytes that do not hash to
    /// `cid` are refused with [`ObjectStoreError::CidMismatch`] before they are decoded.
    pub fn get<T: ContentNode>(&self, cid: &BritCid) -> Result<T, ObjectStoreError> {
        let path = self.base_dir.join(cid.to_string());
        let bytes = fs::read(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                ObjectStoreError::NotFound(cid.clone())
            } else {
                ObjectStoreError::Io(e)
            }
        })?;
        let actual = BritCid::compute(&bytes);
        if &actual != cid {
            return Err(ObjectStoreError::CidMismatch {
                requested: cid.clone(),
                actual,
            });
        }
        serde_ipld_dagcbor::from_slice(&bytes).map_err(|e| ObjectStoreError::Deserialize(e.to_string()))
    }

    /// List all stored CIDs.
    pub fn list(&self) -> Result<Vec<BritCid>, ObjectStoreError> {
        if !self.base_dir.exists() {
            return Ok(Vec::new());
        }
        let mut cids = Vec::new();
        for entry in fs::read_dir(&self.base_dir).map_err(ObjectStoreError::Io)? {
            let entry = entry.map_err(ObjectStoreError::Io)?;
            if let Some(name) = entry.file_name().to_str() {
                if let Ok(cid) = name.parse::<BritCid>() {
                    cids.push(cid);
                }
            }
        }
        Ok(cids)
    }
}

/// Errors from the local object store.
#[derive(Debug, thiserror::Error)]
pub enum ObjectStoreError {
    /// Filesystem error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// Serialization failed.
    #[error("serialization error: {0}")]
    Serialize(String),
    /// Deserialization failed.
    #[error("deserialization error: {0}")]
    Deserialize(String),
    /// Object not found.
    #[error("object not found: {0}")]
    NotFound(BritCid),
    /// The bytes stored under a CID hash to a different CID.
    #[error("object stored under {requested} hashes to {actual}")]
    CidMismatch {
        /// The CID asked for (the file's name).
        requested: BritCid,
        /// The CID of the bytes actually stored there.
        actual: BritCid,
    },
}
