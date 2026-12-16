use std::time::Instant;

use gix_error::Result;
use gix_utils::progress::{self, Progress};

use crate::try_exact_vec;

pub(crate) fn index_entries_sorted_by_offset_ascending(
    limit: Option<u64>,
    idx: &crate::index::File<impl crate::FileData>,
    progress: &mut dyn Progress,
) -> Result<Vec<crate::index::Entry>> {
    progress.init(Some(idx.num_objects as usize), progress::count("entries"));
    let start = Instant::now();

    let mut v = try_exact_vec(
        idx.num_objects as usize,
        crate::metadata_alloc_limit(limit.and_then(|n| usize::try_from(n).ok())),
    )?;
    for entry in idx.iter() {
        v.push(entry?);
        progress.inc();
    }
    v.sort_by_key(|e| e.pack_offset);

    progress.show_throughput(start);
    Ok(v)
}
