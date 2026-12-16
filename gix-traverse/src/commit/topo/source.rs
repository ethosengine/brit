//! Commit byte ownership for the topological walker, independent of traversal ordering.
use gix_error::Result;
use gix_object::{CommitRefIter, FindExt};

pub use gix_object::find::Buffer;

/// Read a commit using the existing parser while letting the caller own its byte storage.
pub trait Source {
    /// Return the requested commit, retaining its backing bytes in `buffer`.
    fn find_commit<'a>(&self, id: &gix_hash::oid, buffer: &'a mut Buffer) -> Result<CommitRefIter<'a>>;
}

impl<T: gix_object::Find> Source for T {
    fn find_commit<'a>(&self, id: &gix_hash::oid, buffer: &'a mut Buffer) -> Result<CommitRefIter<'a>> {
        self.find_commit_iter(id, buffer.owned())
    }
}

/// Use the same commit view (including grafts) to paint the hidden frontier.
pub(super) struct FrontierSource<'a, T>(pub &'a T);

impl<T: Source> gix_object::find::Source for FrontierSource<'_, T> {
    fn try_find<'a>(&self, id: &gix_hash::oid, buffer: &'a mut Buffer) -> Result<Option<gix_object::Data<'a>>> {
        let commit = self.0.find_commit(id, buffer)?;
        Ok(Some(gix_object::Data {
            kind: gix_object::Kind::Commit,
            data: commit.remaining_bytes(),
            object_hash: id.kind(),
        }))
    }
}
