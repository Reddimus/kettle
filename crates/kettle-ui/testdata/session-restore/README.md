# Session restore fixtures

These files pin the saved-session formats that an update must keep reading.
See [Session restore](../../../../docs/SESSION-RESTORE.md#file-formats-and-upgrades).

- `session-5.9.0.json` is a two-window layout written by Kettle 5.9.0's own
  `session::save_to_path`. It has splits, a broadcast group, a saved command,
  a renamed tab, a zoomed tab and a window geometry.
- `session-v1.content` is version 1 output for that layout, with three-field
  rows. Commit `5e8185f2f`, the last that wrote rows without DECSCA runs, saved
  it through `ContentSnapshot::save`. Each pane shows one string from
  `PANE_OUTPUT` in `src/session_content.rs`.
- `session-v2.content` is what the current writer saves for the same output.
  The last pane adds a DECSCA-protected run.

The tests do not regenerate the first two files: they come from older builds.
If the writer changes, `session-v2.content` stops matching. A change older
builds cannot read needs a new version; then rewrite the file with
`cargo test -p kettle-ui --lib write_version_2_fixture -- --ignored`.
