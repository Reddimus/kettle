# Terminal conformance

Part of the [Testing overview](../TESTING.md). The pinned esctest2 and ucs-detect suites and their reference results.

`just conformance` runs two outside suites in a live Kettle window opened at
exactly 80x25 cells. They are local runs, not CI gates: both need a desktop
(on Linux, wrap the recipe in `xvfb-run -a`), and
`scripts/check-conformance.py` fetches them into `target/conformance` at pinned
versions rather than vendoring them. `just conformance-adapter-self-test`
checks the adapter without a desktop and runs in the standard gate. In-process
regressions for the same controls live in
`crates/kettle-core/src/term/conformance.rs` and run with
`cargo test -p kettle-core`.

## esctest2

`just conformance-esctest` checks escape sequences against xterm. The script's
docstring explains its two adaptations: `kettle ctl read_cells` stands in for
DECRQCRA, which Kettle does not answer, and two DECNCSM tests lose xterm's
window-resize precondition. It also selects xterm's post-383 reverse-wrap
profile, which separates mode 45 from mode 1045.

The run fails when the set of failing tests differs from
[`scripts/conformance-esctest-expected.txt`](../../scripts/conformance-esctest-expected.txt),
which groups every known failure by reason. `--update` rewrites it and puts new
failures under an unclassified heading to triage. A subset run (`--include`)
does not compare the list; check its reported failure count and run the whole
suite before merging.

The 6.0.0 reference run passes 459 cases, fails exactly the 67 listed cases,
and reports 41 upstream known-bug results. A known-bug result is not a pass:
the suite's decorators skip or catch those tests, and the expected list does
not freeze them. They come from these profile choices (test names without the
`test_` prefix):

| Count | Cases | Reason |
| --- | --- | --- |
| 11 | `APC_8bit`, `DECID_8bit`, `HTS_8bit`, `IND_8bit`, `NEL_8bit`, `PM_8bit`, `RI_8bit`, `S8C1T_CSI`, `S8C1T_DCS`, `S8C1T_SPA_EPA`, `SOS_8bit` | Decorators require `disableWideChars`. This UTF-8 profile does not enable legacy eight-bit control processing. |
| 19 | `DECRQM_DEC_DECAAM`, `DECRQM_DEC_DECARM`, `DECRQM_DEC_DECARSM`, `DECRQM_DEC_DECCANSM`, `DECRQM_DEC_DECCRTSM`, `DECRQM_DEC_DECESKM`, `DECRQM_DEC_DECHDPXM`, `DECRQM_DEC_DECHEM`, `DECRQM_DEC_DECKBUM`, `DECRQM_DEC_DECKPM`, `DECRQM_DEC_DECMCM`, `DECRQM_DEC_DECNAKB`, `DECRQM_DEC_DECNULM`, `DECRQM_DEC_DECOSCNM`, `DECRQM_DEC_DECPCCM`, `DECRQM_DEC_DECRLCM`, `DECRQM_DEC_DECRLM`, `DECRQM_DEC_DECVCCM`, `DECRQM_DEC_DECXRLM` | Fixed or unmodeled device and peripheral modes; the suite marks these unsupported or permanently reset. No hardware capability is faked. |
| 3 | `DECRQSS_DECELF`, `DECRQSS_DECLFKC`, `DECRQSS_DECSMKR` | Locator, local function-key and modifier-key settings are unmodeled. |
| 1 | `DECSCL_RISOnChange` | Upstream does not try this case. |
| 2 | `DECSED_doesNotRespectISOProtect`, `DECSEL_doesNotRespectISOProtect` | Selective ED/EL keep xterm's ISO protection. ISO protection also applies to ordinary ED/EL/ECH; DECSERA stays DEC-only. |
| 5 | `ManipulateSelectionData_default`, `SMTitle_SetHexQueryHex`, `SMTitle_SetHexQueryUTF8`, `SMTitle_SetUTF8QueryHex`, `SMTitle_SetUTF8QueryUTF8` | Decorators require `xtermWinopsEnabled`. Clipboard and title disclosure and program-controlled window policies stay enforced. |

Neither count establishes complete VT, xterm or Unicode conformance.

## ucs-detect

`just conformance-ucs` measures how many columns the terminal gives Unicode
text, against `wcwidth`. New terminals default to Unicode extended-grapheme
cells (mode 2027); `grapheme-clustering = false` keeps per-codepoint widths.
Compare one candidate in both modes with fresh output directories:

```sh
python3 scripts/check-conformance.py ucs --kettle /path/to/kettle --grapheme-mode off --ucs-all --out /private/run/ucs-off
python3 scripts/check-conformance.py ucs --kettle /path/to/kettle --grapheme-mode on --ucs-all --out /private/run/ucs-on
```

`off` and `on` hold the mode for the whole suite, language measurements
included, confirm it with a DECRQM query in every mode context, write
`mode2027.json`, and restore the previous mode afterwards. A run whose mode
cannot be confirmed fails before measuring. `auto`, the default, keeps the
suite's own choice. None of these options changes expected widths or scoring.
`--ucs-all` forwards the suite's `--all` flag, which measures every width-table
entry instead of only contested ones.

The 6.0.0 reference run, ucs-detect 2.3.8 with `--ucs-all` on Ubuntu 26.04
under Xvfb:

| Measurement | Cases | Mode off | Mode on |
| --- | ---: | ---: | ---: |
| VS15 | 158 | 0.00% | 100.00% |
| VS16 | 426 | 50.00% | 100.00% |
| ZWJ emoji | 1,445 | 0.69% | 100.00% |
| Regional-indicator pairs | 262 | 100.00% | 100.00% |
| Single regional indicators | 26 | 0.00% | 100.00% |
| Fitzpatrick modifiers | 5 | 100.00% | 100.00% |
| Narrow codepoints | 36,254 | 99.94% | 100.00% |
| Wide codepoints | 44,568 | 99.94% | 100.00% |
| Language sequences | 25,043 | 94.35% | 100.00% |

With mode 2027 off, Kettle keeps per-codepoint widths, so a cluster takes the
sum of its codepoints' widths and the cluster rows score low.

`just unicode-tables-check` regenerates the grapheme and bidi tables from the
pinned, licensed inputs without network access and rejects missing or stale
output. It treats implicit text encodings as errors, so it also catches a legacy
Windows code page.

Rendering tests that need a host font or a GPU adapter print a `*_SKIP` marker
when the host lacks one; see
[Host requirements and skipped tests](gates.md#host-requirements-and-skipped-tests).
