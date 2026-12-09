# Brit 0.3.23

This release carries the replay-recovery work prepared as 0.3.22 on `run-ci/brit-0.3.22-integration`. Brit 0.3.22 was released first with derivation notes and `push --ff-only`, so this work ships as 0.3.23 and includes everything in 0.3.22.

Linux replay can use more than 1 GiB of disk for recovery. Run `brit rebase <upstream>` offline as usual. Brit checks the filesystem holding the journal and accounts separately for temporary files on their destination filesystems. Diagnostics report the estimated reservation and the space needed to proceed.

A retained archive can describe the same bytes in several roles, including the worktree, index and object store. On Linux filesystems supporting hard links, byte-identical entries within the archive share one stored file.

To set a smaller journal budget, set `brit.rebase.maxJournalBytes` in your user Git configuration. If a running rebase is interrupted, `brit rebase --status` identifies the next recovery action. Releasing disk space can allow a refused operation to resume. See the [rebase recovery guide](../rebase.md).

The Linux installed-binary qualification exercises a journal over 1 GiB across many files and a clean replay of one regular file over 1 GiB in loose and packed repositories. These cases run offline with 1 GiB of RAM and swap disabled. A separate test opens journals created by 0.3.21 and exercises continuation and abort on a full filesystem.
