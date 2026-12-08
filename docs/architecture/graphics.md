# Extractor and graphics

Part of the [Architecture overview](../ARCHITECTURE.md). Why the image-protocol extractor runs ahead of the VT engine, and the kitty graphics pipeline behind it.

## Why the extractor sits *in front of* the VT engine

The vendored VT engine has no image/graphics support and ignores OSC 7/133. The
`Extractor` is a small state machine that pulls Sixel (DCS), APC `G`, and OSC
1337 image sequences, plus OSC 7 (cwd) and OSC 133 (shell
integration), out of the byte stream. It also consumes Kettle's bounded private
OSC 777 completion metadata before the VT engine can see it. A separate bounded
filter removes only that private sequence from logs and output hooks once per
PTY read; parser chunking can therefore never flood their bounded queues.
Unhandled payloads retain their bytes and BEL/ST terminators. Repeated ESC and
ignored bytes keep escape parsing active; C0 controls execute immediately,
except CAN/SUB, which cancel it. Consumed sequences leave no pending escape in
the engine. Raw output remains byte-exact, except private completions and
overlong escape prefixes: beyond 64 KiB, only their executed controls survive.

Completion protocol v4 adds two bounded presentation hints to the v3 sequenced
envelope. Fish and PowerShell capture the replacement token and current-line
input prefix before their first replacement, then retain both while cycling.
The VT parser bounds token hints at 128 bytes and prefix hints at 1024 bytes.
Unsafe, malformed, or oversized presentation hints degrade to no emphasis or
alignment instead of hiding safe candidates. The renderer may emphasize the
first ASCII case-insensitive label occurrence (or exact non-ASCII occurrence)
and derive the command's start column, but
neither hint can filter, rank, quote, insert, or execute a candidate. Versions
1 through 3 keep their existing wire shape and render without emphasis from the
grid edge.
Unsafe candidate labels are omitted. An unsafe optional description is reduced
to an empty string instead of removing its safe label, so the shell's selected
candidate stays the selected row in Kettle's card.

The completion card uses one geometry function for paint, pointer blocking, and
AccessKit. It prefers to grow upward from the editable command column with its
bottom edge a half cell above the first prompt row. When the upper lane cannot
fit the requested page and the lower lane can show more, it flips below the
final wrapped command row without leaving the terminal grid. The terminal pairs
a request's captured cursor with that reply's input prefix. Ordinary cycling
keeps the pair stable. UI-only dismissal across Ctrl-L, focus changes, shell clears, pointer
dismissal, or a grace timeout hides the card without discarding that pair, so a
same-prefix reply cannot jump to a cursor moved by candidate insertion. A real
editor mutation or command boundary retires both halves. A shell that
re-captures completion after a singleton replacement updates both halves
together. Geometry clamps the card back inside the grid near the right edge.
The header is part of the list container, not an option.
Candidate bounds begin below it, the selected row retains one row of lookahead,
and a prompt without enough space suppresses the card rather than covering
terminal input. A text-and-Tab remote batch discards its stale pre-typing cursor
anchor and uses the safe grid-edge fallback.

Only the 7-bit introducers (`ESC P` / `ESC _` / `ESC ]`) open a control string.
The 8-bit C1 equivalents `0x90` / `0x9f` / `0x9d` are passed through as text,
which is a deliberate refusal rather than an omission — an implementation was
built, reviewed twice, and rejected.

In a UTF-8 stream a raw C1 byte is not distinguishable from mojibake, and the
cost of guessing wrong is the rest of the line. `0x9d` is `¥` in CP437, so a
Windows console program in a legacy codepage printing `¥100 units` hands the
extractor the exact bytes an OSC introducer would produce; the implementation
measured 32 bytes of that line reaching the grid as 7. Narrowing the guess by
requiring a plausible next byte does not help, because a digit is precisely
what follows a currency sign. Recognising the values also means a second scan
pass over every byte of every PTY read, which measured ~1.9× on plain ASCII —
paid by everyone, for a form nothing emits: every terminal library in ordinary
use writes the 7-bit sequences.

The audited gap this leaves is real and small: an application that emits a
Sixel, a kitty image, or an OSC 7 cwd report with a raw C1 introducer gets no
image and no cwd update. None is known to. If one appears, the honest fix is
a mode the host opts into (S8C1T, `ESC SP G`), not a heuristic applied to
every byte of untrusted output.

OSC 133 prompt marks are not raw grid line numbers. The small vendored grid
patch maintains a monotonic `history_origin` whenever retained history is
evicted or cleared; Kettle combines it with the current history size and row to
form a stable document-row id. Prompt navigation converts retained ids back to
display offsets, prunes only ids older than the current origin, clears marks on
reset/reflow where identity cannot be preserved, and leaves normal-screen
marks untouched while the alternate screen is active. A resize may rebase the
latest active prompt when it is provably a single row: widening is safe, while
narrowing is safe only if the cursor remains on the same row. Other reflows
still clear the ring rather than guessing which history row survived.

Completed-command marks use the same ids. Each entry of their 2048-command
ring holds the prompt row, the exit code and the output rows `output..end`:
the cursor's row at OSC 133 C and at D, or the row below it when the cursor is
past the first column. In that case D also keeps the cursor's column, unless a
wrap is pending at the right margin, and a hash of the row's text from there
on: the next prompt can follow the output on its last row. The selection
stops before that column only once that text has changed, so a prompt that
starts on another row leaves the row whole. A scroll moves that span only
when every row in it moves by the same amount, which checking the span's ends
and the screen and region edges inside it proves; any other scroll empties
the span and keeps the tick. Reflow, reset and a journal overflow clear the
ring. Select Command Output converts the span back to grid lines under the
term lock.

Vi mode deliberately stays inside `alacritty_terminal`: Kettle toggles
`TermMode::VI`, dispatches native `ViMotion`, uses the engine's vi cursor and
selection, and renders the captured native state. The UI's `ViState` stores
only the owning pane and whether visual selection is active; the visual kind
(`v`, `V`, Ctrl-v) is the engine selection's own `SelectionType`. This single-owner
model keeps viewport following, reflow, scrollback rotation, and selection
invalidation consistent with the grid. The renderer marks the mode from the
captured `PaneSnapshot::vi_mode` with a chip (`scrollback::vi_mode_chip`) in the
kept-history label's lane and style: top right, else bottom right above the
jump button, placed only where `rect_covers_text` finds no text, cursor or
selection under it, and left out when both places are covered. It looks for
them where the frame drew them: in a row with right-to-left text, at the
visual columns of that frame's bidi layout (`PaneBidi`), not at their
logical cells.

## kitty graphics pipeline

The biggest VT extension. Decoding lives in `kettle-vt::kitty` (pure,
heavily unit-tested); per-terminal registries live on `kettle-core::Terminal`
and are populated by the parser worker; the renderer reads them each frame.

`kettle-vt::GraphicsLimits` is the single allocation envelope for this path.
Escape sequences are capped at 16 MiB; kitty transmissions at 96 MiB with at
most eight/128 MiB in flight; decoded images and individual textures at 64 MiB;
animation payloads at 128 frames/128 MiB; and placements at 256. RAII leases
charge Kettle-owned decoded buffers, image textures, custom glyph atlases, and
instance buffers to a 256 MiB terminal/window scope and 512 MiB process
accounts. A separate 192 MiB transient CPU ceiling is shared by each terminal's
active/inactive screens, partial transmissions, escape storage above 64 KiB,
queries, upload staging, and animation decode scopes. Transient leases charge
both that ceiling and the 512 MiB process CPU account; retained pixels have
separate scope counters. A refusal rolls back both charges and keeps the existing
protocol refusal/reply behavior. Independent terminals share only the process
account, so one terminal at its transient ceiling leaves room for another decode
unless other process allocations exhaust that account.

The maximum-size Kitty extractor regressions measure 176,160,750 bytes with
1-byte and 4 KiB protocol chunks, 180,355,038 bytes with seven 11 MiB chunks,
a 15 MiB chunk and the remainder, 192,937,966 bytes with a full 16 MiB
final sequence, and 192,937,970 bytes when replaying that upload from a
synchronized-output journal. Replay consumes the saved sequence allocation
and its lease directly, keeping the live PTY parser separate from protocol
dispatch. The worst peak is just under 184 MiB: 96 MiB accumulated
transmission + 72 MiB base64 output + 16 MiB sequence (plus four framing bytes
in the synchronized case).
Rounding up to 184 MiB and adding 8 MiB headroom keeps the ceiling at 192 MiB.
Kitty accumulates payloads in separately allocated segments that never resize.
Small initial segments grow geometrically up to 1 MiB per new segment, keeping
metadata bounded even with 1-byte chunks. Each segment's capacity is charged
before allocation; the final segment is capped by the remaining transmission
allowance. No payload reallocation retains an old and a new copy at once.
Base64 filtering uses a fixed 4 KiB stack block, without a whitespace-free payload
copy, reading across segment boundaries even when a base64 quartet spans
allocations. The accumulator and its lease drop before inflation; compressed
bytes and their lease drop before image decoding. Inflation grows geometrically
under its cap, charging old capacity during moving reallocations. It keeps
capacity charged and compacts any unused capacity only after releasing compressed
input. iTerm2 uses the same bounded base64 filtering on a single bounded OSC body,
with no separate payload accumulator. Sixel has no intermediate base64 or inflated buffer;
its old/new canvas overlap during geometric growth and final compaction already
uses retained image leases and remains bounded by the image and process limits.
All transmission, inflate, image, in-flight, dimension, and work limits still
apply; file/shm Kitty media remain unsupported. Decoder scratch remains charged:
non-JPEG codecs use the per-image bound, while JPEG uses the existing checked
input/geometry estimate and can refuse on either transient or process pressure.
Decoders reserve before allocation. Pixels and their CPU lease share
one `Arc<PixelBuffer>`; retaining a pixel handle keeps its allocation charged
even after its last `ImageData` wrapper is dropped. Read-only access cannot
detach the lease or resize the buffer. Copy-on-write reserves a second image
while retaining the original snapshot's charge. Encoded images parse their headers once
with the decoder's existing dimension and working-allocation limits, then
reserve the actual RGBA output size before decoding pixels. The separate
conservative scratch reservation follows the codec bounds above;
unused output capacity does not consume the retained-image quota. Consuming an
already-RGBA8 decoded buffer avoids an extra full-image copy. Partial animation
frames compose onto a full base-sized canvas. If neither a background/edit frame
nor that canvas can be obtained, the request leaves the stored image and frames
unchanged; the decoded patch cannot substitute for the canvas. Before uploads,
each image layer derives its live set from the complete drawable frame,
including images drawn later. The GPU and CPU layers share the live-set rule: a
fully clipped placement, or an image no texture can hold, is not live, so it
cannot keep a reservation a visible image needs. Root-frame edits refresh the active screen's physical,
virtual, and relative placement bases through one shared core helper, including
synchronized replay. Placement geometry, appended frames, frame selection, and
the playback clock survive the refresh. Frame composition uses uppercase `X`/`Y`
for the source and lowercase `x`/`y` for the destination. Appended frames default
to 40 ms when `z` is omitted or zero; root frames retain their zero default.
Edits without a nonzero `z` preserve existing frame timing, and negative gaps
remain gapless. Matching numeric ids in the inactive
screen remain independent. The update walks each active registry once and
clones pixel handles without copying image payloads, taking O(placements +
animation frames) time and O(1) extra metadata beyond the animation snapshot.
Relative parent resolution preserves `(image id, placement id)` keys in both
concrete origins and relative-chain edges. One metadata-only resolver serves
render-time tiles and live/synchronized spatial deletion. Nonzero `Q=` selects
only the named placement. Omitted/zero `Q=` selects the smallest concrete
placement id, or the smallest relative id when there is no concrete parent.
A virtual prototype without visible cells has no concrete origin and cannot
shadow a physical parent in this default selection.
Virtual placeholder cells resolve their omitted placement id using the existing
smallest-prototype rule; only registered prototypes contribute origins, and
minimum coordinates are accumulated separately for each prototype. Physical
anonymous placements retain the first actual origin rather than combining two
placements' coordinates. Registry locks are acquired separately after the grid/
geometry snapshot; origin preparation adds no pixel owners. Empty relative
registries return immediately. Preparation takes expected O(placements + cells)
time and O(placements) metadata, and each chain retains the eight-hop bound.
The image-only public `resolve_chain` helper remains available for compatibility;
terminal callers use the keyed resolver.

Image-id retransmission separates parsed command metadata from interpretation.
The stored image is retired, with a deletion callback, only once its replacement
has decoded: a single command is decoded before retirement, and a chunked
upload when its final chunk arrives. Until then the old image and the buffered
upload are both charged, and a replacement that cannot be decoded beside the
old image is refused. Kitty instead frees the old image when the upload starts.
Core releases physical, virtual, relative, and animation owners through the
existing deletion cascade before the replacement is admitted; unrelated partial
uploads survive. A stale partial frame of the same image is cancelled when the
upload starts and its slot can serve the new upload. Synchronized replay applies each chunk immediately,
rather than retaining a vector of decoded image owners until parsing completes.
A checked extractor epoch invalidates pending work when callbacks reset graphics,
switch screens, or feed a newer graphics command. Raw output is emitted once with
its original terminator before the callback. Encoded payload headers still parse
once in the existing decoder; command preparation borrows the payload. Retirement
uses existing placement/relative metadata and never copies pixel buffers. Strong
external snapshots retain their real leases and can still cause refusal. A
replacement that fails to decode leaves the old image in place; one refused at
admission, after retirement, does not restore it. Self-composition drops its source handle after copying the
rectangle, so it does not force an otherwise unnecessary canvas copy.

Retired textures with exactly the dimensions of a new image transfer their
texture, sampler bind groups and existing GPU lease to that image; incompatible
and excess textures are released before new allocations. An unused transfer is
released on every upload exit, including instance-buffer admission failure.
Frame preparation takes expected O(placements + cached textures) time and
O(placements + retired textures) temporary metadata, with no texture sorting.
Cache identities use weak pixel-allocation pins: their control blocks cannot
be reused while cached, but CPU pixels and their leases can be released. A
composition with only weak cache pins transfers the pixel buffer and lease to
a fresh allocation key without copying pixels or reserving extra quota. A
racing strong upgrade takes the fallible copy-on-write path; refusal preserves
the destination's pixels and key. Composition takes O(clipped patch pixels)
time with exclusive pixel ownership, or O(canvas bytes + clipped patch pixels)
with a retained strong snapshot, and uses at most one extra canvas allocation.
An oversized, unterminated control
string is quarantined for at most one additional 64 KiB recovery window before
the extractor returns to ground state. The 256-placement limit applies to
inline terminal images; the independent wallpaper pipeline permits up to 4096
tile instances and batches consecutive tiles that share a texture.

Kitty placement intent stays attached to each placement rather than being
rounded into cells once. The core re-resolves source crop (`x/y/w/h`),
destination columns/rows (`c/r`), in-cell offsets (`X/Y`), one-axis
aspect-preserving sizing, and `C=1` cursor suppression against the current
cell/pixel geometry after a DPI change. Deletion covers every spatial/id
selector plus frame deletion, distinguishes lowercase retain-data from
uppercase free-data, and feeds the actual removed placement keys back into the
decoder before later APCs in the same PTY read are parsed.
Regular and placeholder placements use the grid's monotonic `history_origin`
plus their grid-relative row, not a reusable `history_size + line` coordinate.
Snapshots carry that origin to the renderer; the parser prunes a placement only
when its half-open row span is wholly older than retained history, including
after a synchronized-update timeout, and resize performs the same cleanup after
history-limit changes. Placeholder projection adds `display_iter`'s already
scrollback-relative line exactly once.

Before upload, each inline image draw instance is clipped on the CPU to the
intersection of the pane interior and exact terminal grid. The destination and
source UV rectangles move by the same normalized fractions, preserving pixel
scale while excluding padding, borders, top/bottom pane titlebars, sibling
panes, and window chrome. Fully outside, degenerate, non-finite, and zero-line
viewport placements produce zero-sized indexed slots so existing same-texture
batch offsets remain stable. The independent wallpaper pass has no pane clip.

The active graphics registries are buffer-local. Mode 47 switches to and from a
persistent alternate graphics store. Mode 1047 preserves that store on entry
and clears it on exit. Mode 1049 saves/restores the text cursor, clears
alternate graphics on entry, and preserves them on exit. Every mode parks and
restores the primary Sixel/Kitty/iTerm2 registries and switches the extractor
between independent Kitty image-id stores. ED 2 clears only the active
registries/store; RIS clears both and returns graphics extraction to primary.

The vendored terminal engine reports these committed mutations through an
authoritative journal in parser execution order, rather than making the image
extractor infer terminal state from bytes. Each terminal retains at most 256
events. Compatible adjacent scrolls coalesce while preserving the first and
last monotonic screen-top ids; overflow is sticky until the next drain. The
parser worker drains the journal after each text chunk; during DEC 2026 replay,
it also drains through the matching unforgeable marker before applying the
deferred graphics control at that exact ordering point. A natural close and
forced timeout/EOF use the same replay path. If either bounded journal
overflows, a marker does not match its deferred control, or the final
active-screen snapshot disagrees with the applied sequence, Kettle clears both
graphics buffers and resynchronizes extraction to the engine's active screen.

Scroll events carry direction, page margins, count, pre/post screen-top ids,
and screen height. A placement wholly inside the margins moves with the text;
if the move crosses a margin, its destination height and normalized source
range are permanently cropped by the same fraction. That range composes with
any existing Kitty source rectangle. The original Kitty placement parameters
remain attached to the fragment: a later monitor/DPI change re-resolves the
source rectangle and horizontal/natural geometry, reapplies the composed crop
to the new full destination height, and preserves the fragment's post-scroll
document anchor and fractional y offset. Removed pixels therefore stay removed
without freezing natural-size or one-axis-auto geometry at the old monitor's
cell dimensions. A placement already crossing a margin stays at its visual row.
Top-anchored scrolling uses the complete monotonic screen-top delta, so
coalescing more scrolls than the page height still preserves document anchors;
rows fixed outside the region are reanchored to keep their viewport position.

Column reflow clears regular/relative placements whose document rows cannot be
mapped exactly, but retains virtual prototypes and animations because the
Unicode placeholder cells themselves are reflowed by the grid.

Kitty capability queries (`a=q,i=`) decode direct RGB/RGBA, compressed data,
and supported encoded images without retaining or replacing an image. Their
separate partial accumulator shares the existing transmission ceilings;
temporary decoded pixels use a fresh retained scope under the same process
account while transient storage shares the terminal ceiling, so a full terminal
retained quota does not prevent a capability probe. All
temporary leases are released before the reply. Typed query results become
`Chunk::GraphicsReply` and use the existing `EventProxy` PTY-write channel in
wire order. Queries and their continuations bypass DEC 2026 graphics deferral;
they answer immediately even when later device attributes wait for the
synchronized update to end. `q=1` suppresses success and `q=2` all replies.
File, temporary-file, and shared-memory queries return unsupported; queries
require a nonzero image id. Retransmission retires the old
image and its placement/animation owners after the replacement pixels decode.
Relative rendering and spatial deletion resolve the exact `(P, Q)` parent key.

Ordinary transmit/placement commands use a typed result separating partial
uploads, stored images, refusals, and placements awaiting Core admission. Numeric
reply identity and effective quiet mode travel with the command accumulator and
pending placement, never with retained pixels or renderer snapshots. First-chunk
identity survives completion; only nonzero continuation quiet settings replace
the previous setting. `GraphicsReply` shares the existing PTY reply transport
with capability queries. Anonymous commands have no reply obligation.

Physical placement exposes `Result<Option<GraphicsEventBatch>, ...>` so accepted
`C=1` placement remains successful without a cursor-generated batch. Virtual and
relative placement reply only after Core inserts the corresponding registry
entry. A refused replacement restores the prior decoder definition only when
the original screen/epoch and attempted definition still match; it cannot
restore definitions cleared by reflow. Successful admission retains the new
relative definition if reflow cleared it between decoding and admission, while
preserving any newer definition. Explicit parent keys use direct map
lookups, while an unspecified parent placement searches the existing bounded
registries. Completion metadata is consumed before retaining the placement.

Synchronized replay receives the required PTY reply sink and sends ordinary
replies after actual admission. The existing synchronized-output timeout flushes
a pending upload when a child waits for a reply before closing the update;
capability queries still bypass deferral. Frame uploads (`f`) and composition
(`c`) use the same typed completion transport. The extractor emits the animation
refresh before its reply, so Core refreshes its registries before a waiting child
receives completion, including synchronized replay. A successful frame upload
reports its actual one-based frame number; composition replies omit that field.

Frame uploads require an existing root. Edits address existing one-based frames;
zero, omitted, or beyond-last upload selectors append a frame. An appended patch
uses a transparent canvas unless `Y` supplies a color or `c` selects an existing
background frame.
Decoding and background copies use a temporary retained scope under the same
process account, then transfer the completed frame into the terminal scope only
after admission. Frame composition validates both rectangles before mutation;
zero or omitted dimensions select the complete source canvas. A transient crop
charges process memory without competing with retained pixels. In-place edits
reuse an unshared allocation, while existing renderer snapshots trigger the
shared copy-on-write path. Missing frames, overlapping self-copies, invalid
rectangles, and unavailable storage return typed errors without changing pixels.
Animation controls cannot create playback state before a root exists, and invalid
current-frame selectors leave playback selection unchanged.

Kitty transmission decodes once into a temporary retained scope under the existing
process account, sharing its terminal's transient ceiling. At retained-byte or
active image-count pressure, extraction requests an admission plan before publishing the new image. The Core handler adds metadata
for physical, virtual, relative, animation, and inactive-screen owners without
cloning pixels. Weak allocation witnesses allow planning to read current strong
owner counts without retaining pixels; current scope usage also reflects snapshots
released after request creation. Core holds its registry guards in the existing
images -> virtuals -> animations -> relatives -> inactive order through planning
and removal, without acquiring Term. Candidates are ordered by unplaced status,
then creation order; a count slot must come from the active screen. Allocation
aliases count once, and external render snapshots keep their pixel charge. If
eligible owners cannot release enough bytes and a slot, existing images remain
intact. A successful plan
removes the selected registries and relative descendants before transferring the
staged reservation atomically into the shared terminal scope, without copying
pixels. The process account must also have room for the staged decode; exhaustion
there can refuse a transmission before any eviction.
Synchronous `Extractor::feed_with` feedback releases the chosen owners before
admission completes. The collecting `feed` API omits quota requests because they
cannot be acted on after it returns; an upload that still lacks space is refused.

For N image roots, A pixel allocations, P placement/frame owners, and E relative
edges, metadata collection and batch removal take O(N + A + P + E) expected time,
with O(N log N) candidate ordering and O(N + A + P + E) temporary space. This is an
algorithmic bound, not a measured renderer or quiet-window performance result.

```mermaid
graph LR
    apc["APC G payload"] --> kit["kittyState::feed"]
    kit -->|"a=t/T, a=p"| place["images registry<br/>(at cursor, z-ordered)"]
    kit -->|"a=p,U=1"| virt["virtuals registry<br/>rows×cols box"]
    kit -->|"a=f / a=a / a=c"| anim["anims registry<br/>frames + AnimationState"]
    kit -->|"a=p,P=,Q="| rel["relatives registry<br/>(parent, h, v)"]
    grid["U+10EEEE cells<br/>(fg=id, diacritics=row/col)"] --> ph["placeholder_tiles()<br/>resolve_run + source rect"]
    virt --> ph
    anim --> clk["current_frame(clock)<br/>swaps Placement.img"]
    rel --> rt["relative_tiles()<br/>resolve_chain(depth≤8)"]
    grid --> rt
    place & ph & rt & clk --> draw["render_frame: shared texture + per-instance UVs"]
```
