# Archived Windows performance evidence boundary

Part of the [Architecture overview](../ARCHITECTURE.md). History of the Windows comparison harness that Kettle 4.0 removed.

Kettle 4.0 removed the Windows PowerShell comparison suite from `scripts/perf/`.
The complete final harness is archived at the `v3.3.0` tag. This section keeps
its implementation history; none of the paths or commands below are part of the
current test or release architecture.

The archived suite was a release-evidence system, not a collection of ad-hoc
timers. Its orchestrator created a new result directory, resolved and read-locked
every production harness script and generated comparator configuration,
recorded their SHA-256 identities, and held those locks until the live run
finished. Release evidence compared a clean current checkout with an exact
executable from a verified prior release; both candidates carried full
source-commit and binary identities.

```mermaid
flowchart LR
    accTitle: Archived Windows performance pipeline
    accDescr: The harness runs balanced terminal schedules and probes, collects evidence over private pipes, and scores a sanitized bundle.
    O["perf-all.ps1<br/>lock harness + configs<br/>capture machine/display/toolchain"] --> S["Williams-balanced<br/>terminal schedules"]
    S --> P["startup / idle / latency /<br/>throughput / hover / monitor probes"]
    P --> C["current-user named pipes<br/>nonce + exact client PID<br/>bounded binary/JSON frames"]
    W["pinned WSL launcher +<br/>pinned vtebench source"] --> R["locked Windows relay<br/>private binary stderr frame"]
    R --> C
    C --> E["raw JSON and DAT evidence"]
    E --> V["retained no-follow snapshot<br/>strict UTF-8 + bounded tree"]
    V --> G["score.ps1<br/>schema + provenance +<br/>statistics gates"]
    G --> U["sanitized JSON-only bundle<br/>exact-handle revalidation"]
```

Several archived boundaries were deliberate:

- Live result transfer never trusted a predictable temporary pathname.
  Throughput and vtebench relays used current-user-only named pipes, random
  capabilities, exact client-process ancestry, bounded frames, strict UTF-8
  where the payload is textual, and finite connect/read/process deadlines.
- WSL vtebench inherited terminal output so the emulator received the real
  workload, while a separate binary control frame carried only the exit status
  and bounded DAT evidence back to the locked Windows relay. The Windows WSL
  launcher, relay, Linux source revision, built binary, and workload runner were
  part of the recorded toolchain rather than ambient command-name lookups.
- Scoring opened a bounded, no-follow snapshot of every authoritative input and
  retained identity locks for the full evaluation. Duplicate or
  case-equivalent JSON keys, byte-order marks, invalid UTF-8, oversized files,
  reparse points, and post-open identity changes were fatal.
- Publication copied only the allowlisted JSON result set into a newly created
  staging tree. The sanitizer retained exact handles, revalidated the complete
  tree after the move, and rolled back if a path, stream, child set, or content
  identity changed. Raw evidence remained private and was never modified in
  place.
- Physical-display identity accepted WMI only as a same-instance
  monitor/connection pair with an explicitly physical Windows output
  technology. Miracast and indirect display paths were excluded. If that
  connection was absent, the fallback bound one desktop source to one active
  physical CCD monitor/connection pair, required its exact
  `GUID_DEVINTERFACE_MONITOR` class, derived a single registry location from
  that strict path, and validated the complete EDID and CCD identifiers. It
  never mixed WMI monitor identity with a CCD connection or scanned registry
  instances by model. The scorer distrusted the serialized acquisition,
  reconstructed unique monitor/connection/screen mappings, and re-applied the
  physical allowlist; missing, ambiguous, synthetic, or inconsistent evidence
  remained unidentified.
- Display topology was part of the run identity. Only the dedicated transition
  probe could move Kettle between the two pinned EDID-backed screens; any other
  topology change invalidated release evidence. Virtual or fallback displays
  could exercise the manifest and synthetic protocol paths but could not
  support a comparative release claim.

At `v3.3.0`, `docs/TESTING.md` defines the suite's validation gates and
`docs/PERFORMANCE.md` defines the claims that could be made from a passing run.
