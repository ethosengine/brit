# Brit 0.4.3 candidate

After a local push receives its status report, Brit closes the request pipe
and gives receive-pack up to two seconds to exit. This lets the receiver
remove its own quarantine after a hook rejection. Brit never deletes objects
or quarantine directories. Interrupted transfers and SSH retain their
existing shutdown behavior. The explicit lease still requires a fast-forward.
