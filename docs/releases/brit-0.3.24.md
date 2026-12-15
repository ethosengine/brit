# Brit 0.3.24

Use `brit show --name-only <merge>` to list paths where the merge result differs from every parent. A path taken unchanged from one parent stays out of the list. Combined patches and status columns still require Git.

Brit now distinguishes requests for the missing `bundle` and `format-patch` commands in private feedback. Both requests still exit with status 2. Unrecognized command names stay out of feedback records.
