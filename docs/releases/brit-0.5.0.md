# Brit 0.5.0 candidate

Switch, fast-forward merge and pull now write their recovery plan once. Brit
stores the file and index images in one private pack, seals a checksummed plan,
and then records only a small phase as it goes. Earlier versions rewrote the
whole journal for every file, which cost tens of gigabytes on a large checkout.

After the commit decision, `--continue` finishes the index, references and logs
and leaves worktree files alone, so an edit made after the decision survives.

The recovery record is version 4, and version 3 is not read. Before replacing
the binary, finish or abort every pending switch, merge and pull with the Brit
that started it, in each worktree. Each version refuses the other's record and
changes nothing. See "Upgrading the checkout journal" in
`docs/mutation-guards.md`.

If an image in the pack is damaged before the decision, both `--continue` and
`--abort` refuse and keep the evidence.

The release pairs brit-cli 0.5.0 with gitoxide-core 0.65.5 and gitoxide 0.62.5.
