# Extractor and graphics

Part of the [Architecture overview](../ARCHITECTURE.md). Why the
image-protocol extractor runs ahead of the VT engine, the shell metadata it
carries, and the kitty graphics pipeline behind it.

## Why the extractor sits *in front of* the VT engine

The vendored VT engine has no image support and ignores OSC 7 and OSC 133. The
`Extractor` (`kettle-vt`) is a small state machine that takes Sixel (DCS),
kitty (APC `G`) and iTerm2 (OSC 1337) images, OSC 7 working directories and
OSC 133 prompt marks out of the byte stream before the engine sees them. It
also consumes Kettle's private OSC 777 completion metadata. Adding these
protocols here avoids forking the engine.

Rules the extractor keeps:

- Unhandled payloads keep their bytes and BEL or ST terminators. Consumed
  sequences leave no pending escape in the engine.
- Raw output stays byte-exact, except private completion metadata and escape
  prefixes longer than 64 KiB, of which only the executed controls survive.
  An oversized, unterminated control string is quarantined for at most one more
  64 KiB window before the extractor returns to ground state.
- C0 controls inside a sequence execute immediately, except CAN and SUB, which
  cancel it. Repeated ESC and ignored bytes keep escape parsing active.
- A separate bounded filter strips the private OSC 777 sequence from logs and
  output hooks once per PTY read, so parser chunking cannot flood their queues.

Only the 7-bit introducers (`ESC P`, `ESC _`, `ESC ]`) open a control string.
The 8-bit C1 forms `0x90`, `0x9f` and `0x9d` pass through as text on purpose.
In a UTF-8 stream a raw C1 byte cannot be told apart from legacy-codepage text
(`0x9d` is `¥` in CP437), and a wrong guess eats the rest of the line.
Recognising them would also add a second scan over every PTY byte. The cost is
that a program emitting an image or OSC 7 report with a raw C1 introducer gets
no image and no working-directory update; none is known to. If one appears,
the fix is an opt-in mode (S8C1T, `ESC SP G`), not a heuristic over all output.

## Prompt and command marks

OSC 133 prompt marks are stable document-row ids, not raw grid line numbers.
The vendored grid keeps a monotonic `history_origin` that advances whenever
retained history is evicted or cleared; Kettle combines it with the history
size and row. Prompt navigation converts ids back to display offsets and prunes
only ids older than the origin. Reset and reflow clear the marks where identity
cannot be kept, and normal-screen marks stay untouched while the alternate
screen is active. After a reflow, `rebase_prompt_marks_after_reflow`
re-attaches each snapshotted prompt mark by its logical-line offset from the
cursor, keeping it only if that logical line's fingerprint still matches. When
a top-row cursor shifts against scrollback or history eviction, it requires a
unique non-empty fingerprint match at or above that offset and drops ambiguous
marks.

Completed-command marks use the same ids in a 2048-command ring. Each entry
holds the prompt row, the exit code and the output rows from OSC 133 C to D.
When D arrives with the cursor past the first column, the entry keeps the
cursor's column and a hash of the rest of that row, because the next prompt
can share the last output row; Select Command Output stops before that column
only once that text has changed. A scroll moves the span only when every row
in it moves by the same amount; any other scroll empties the span and keeps the
exit tick. Reflow, reset and a journal overflow clear the ring.

## Completion metadata

Fish and PowerShell send their completion candidates over the private OSC 777
sequence; [Shell integration](../SHELL-INTEGRATION.md#completion-list) covers
what users see. Protocol v4 adds two presentation hints: the replacement token
(at most 128 bytes) and the current-line input prefix (at most 1024 bytes).
Hints can only emphasise a label and align the card. They never filter, rank,
quote, insert or execute a candidate, and a malformed or oversized hint
degrades to no emphasis. Unsafe labels are dropped; an unsafe description
becomes empty, so the shell's selected candidate stays the selected row.
Versions 1 to 3 keep their wire shape and render from the grid edge.

One geometry function serves the card's paint, pointer blocking and
AccessKit tree. The card grows upward from the editable command column and
flips below the command when only the lower lane fits more rows. The terminal
pairs a request's captured cursor with its reply's input prefix. UI-only
dismissal (Ctrl-L, focus change, pointer, timeout) hides the card but keeps
that pair, so a same-prefix reply cannot jump to a cursor that candidate
insertion moved. A real edit or a command boundary retires the pair.

## kitty graphics pipeline

Decoding lives in `kettle-vt::kitty` as pure code. Per-terminal registries live
on `kettle-core::Terminal`, the parser worker fills them, and the renderer
reads them each frame.

```mermaid
graph LR
    accTitle: Kitty graphics registries
    accDescr: Kitty graphics commands fill the image, virtual, animation, and relative registries, which resolve into tiles drawn from one shared texture.
    apc["APC G payload"] --> kit["KittyState::feed"]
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

### Memory budget

`kettle-vt::GraphicsLimits` is the single allocation envelope for every image
protocol: sequence, transmission, in-flight, image, animation and placement
caps, plus three accounts that RAII leases charge:

- a retained scope per terminal or window for decoded pixels, textures, glyph
  atlases and instance buffers;
- a transient CPU ceiling per terminal, shared by both screens, partial
  transmissions, large escape storage, queries, upload staging and animation
  decodes (the reason for its size is next to the value);
- process-wide CPU and GPU accounts that every scope also charges.

A refusal rolls back every charge and keeps the protocol's normal refusal
reply. Independent terminals share only the process account.

Allocation rules a change must keep:

- Charge before allocating. Kitty payloads accumulate in separately allocated
  segments that never resize, so no reallocation holds an old and a new copy at
  once. Base64 filtering streams through a fixed 4 KiB block.
- Release each stage before the next: the accumulator before inflation, the
  compressed bytes before image decoding. Decoders parse headers once and
  reserve the RGBA output before decoding pixels.
- Pixels and their lease share one `Arc<PixelBuffer>`, so a retained handle
  keeps its bytes charged. Copy-on-write reserves a second image while the
  original snapshot stays charged.
- Before upload, each image layer derives its live set from the whole frame.
  A fully clipped placement, or an image no texture can hold, is not live and
  cannot keep a reservation a visible image needs.
- File, temporary-file and shared-memory kitty media stay unsupported.

When a transmission meets retained-byte or image-count pressure, the extractor
asks Core for an admission plan. Core takes its registry locks in the order
images, virtuals, animations, relatives, inactive screen, and never takes the
`Term` lock while planning. Unplaced images go first, then oldest. If eligible
owners cannot free enough, existing images stay intact and the upload is
refused. Only `Extractor::feed_with` can act on a plan; the collecting `feed`
API refuses an upload that lacks space.

### Images and placements

Retransmitting an image id retires the stored image only after its replacement
has decoded, unlike kitty, which frees it when the upload starts. Until then
both are charged, and a replacement that cannot decode beside the old image is
refused. A checked extractor epoch invalidates pending work when graphics
reset, the screen switches or a newer command arrives. Retired textures with
the same dimensions hand their texture and GPU lease to the new image.

Placement intent stays attached to each placement instead of being rounded to
cells once: crop, size, in-cell offsets and `C=1` are re-resolved after a DPI
change. Placements anchor to `history_origin` plus their grid row, and the
parser keeps a placement while any painted or addressable row remains in
history. Visible deletion uses the painted extent, and cell selectors use
the effective cell span.
Unless `C=1` keeps the cursor still, a Kitty placement advances it to the
image's last row. At the bottom margin, the terminal reserves rows at the
starting column before moving right. Only a placement starting inside both
sets of margins can scroll. Reservation stops when the image reaches the
top margin or after 256 scrolls.
An image that ends exactly at a margin moves with the text. Whole-row
scrolls preserve its pixel offsets and carry even partly visible images into
history. Before refitting a Sixel or automatic iTerm2 image, Kettle crops
pixels above the oldest retained row using the previous grid's pixel positions.
Deletion feeds the removed keys back to the decoder before later APCs in the
same PTY read are parsed.

Relative placements resolve exact `(image id, placement id)` parent keys, with
at most eight hops. A nonzero `Q=` names one placement. Omitted or zero `Q=`
picks the smallest concrete placement id, or the smallest relative id when no
concrete parent exists. A virtual prototype without visible cells cannot
shadow a physical parent.

Each inline image instance is clipped on the CPU to the pane's terminal grid,
moving source UVs by the same fraction, so images never cover padding, pane
titlebars, siblings or window chrome. A fully hidden instance becomes a
zero-sized slot so the batch offsets of other instances stay stable. The
wallpaper pass is separate and has no pane clip.

### Screens, scrolling and reflow

Graphics registries are per buffer. Mode 47 switches to and from a persistent
alternate store, 1047 keeps it on entry and clears it on exit, and 1049 clears
it on entry and keeps it on exit. Every mode parks the primary registries and
switches the extractor between separate kitty image-id stores. ED 2 clears only
the active store; RIS clears both.

The vendored engine reports committed screen mutations through a bounded
journal (`GRAPHICS_EVENT_JOURNAL_CAPACITY`) in parser order, so the extractor
never infers terminal state from bytes. The parser worker drains it after each
text chunk, including inside a DEC 2026 synchronized update, so each graphics
command applies against the screen at its place in the stream. If the journal
overflows or the final screen disagrees with the replayed events, Kettle clears
both graphics buffers and resynchronizes.

A placement inside the scroll margins moves with the text. One that a scroll
pushes across a margin is cropped permanently by the same fraction, and that
crop survives a later DPI change. Column reflow drops regular and relative
placements whose rows cannot be mapped exactly but keeps virtual prototypes
and animations, because the grid reflows their placeholder cells.

### Queries, replies and animation

Capability queries (`a=q`) decode without storing anything, in their own
temporary scope, so a full retained quota does not block a probe. Every reply
becomes `Chunk::GraphicsReply` and goes through the same `EventProxy` PTY-write
channel as other terminal replies, in wire order and also inside a
synchronized update. `q=1` suppresses success replies and `q=2` all replies.
Ordinary replies leave only after Core admits the placement, and an animation
refresh is applied before its reply, so a child waiting on the reply sees the
new state.

Frame uploads need an existing root image. Zero, omitted or past-the-end frame
selectors append; appended frames default to a 40 ms gap, and root frames keep
zero. A partial frame composes onto a full canvas; if no canvas can be
obtained, the image stays unchanged. Invalid rectangles, missing frames and
overlapping self-copies return typed errors without touching pixels.
