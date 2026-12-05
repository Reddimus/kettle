//! Kitty graphics protocol decoder. Common transmission path (RGB/RGBA/PNG,
//! zlib optional, chunked) plus the advanced ops kettle supports:
//!
//! - `a=t` transmit only (store, don't display) — later shown with `a=p`
//! - `a=T` transmit and display
//! - `a=p` put a previously transmitted image (by id or number) at the cursor
//! - `a=d` delete images and placements (every `d=` selector)
//! - `z=`  z-index ordering between images
//! - `U=1` *virtual placement*: the image is stored and a rows×cols virtual
//!   placement registered, but nothing is drawn at the cursor — it is shown
//!   later via Unicode placeholder text (see [`crate::placeholder`])
//!
//! - `a=f` transmit animation frames (full or partial-rect over a
//!   previous-frame / `Y=` color / transparent canvas; `r=` edits a frame
//!   in place); `a=a` control (current frame / run-stop / loop / gap);
//!   `a=c` copy a rectangle between frames; `a=d,d=f` frame delete
//! - `a=p,P=,Q=` *relative placement*: recorded with its `H/V` cell offset
//!   and parent; the on-screen position is resolved from the parent at
//!   render time (see `resolve_chain`). Parent deletion cascades to relatives.
//!
//! Spec: `kitty/docs/graphics-protocol.rst`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;

#[cfg(test)]
use base64::Engine;

use crate::graphics_limits::{GraphicsBudget, GraphicsReservation, InFlightReservation};
use crate::image::{
    DecodeError, ImageData, Placed, PlacementGeometry, PlacementParams, rgba_bytes,
};

// All byte/count ceilings come from `GraphicsLimits`; keeping one source of
// truth prevents the extractor, decoder, and renderer envelopes from drifting.

#[derive(Default)]
struct Acc {
    control: String,
    payload: Payload,
    reservation: Option<GraphicsReservation>,
    in_flight: Option<InFlightReservation>,
    reply: Option<ReplyIntent>,
}

const PAYLOAD_SEGMENT_BYTES: usize = 1024 * 1024;

// Segments never resize. Small initial appends start with small segments; later
// segments double up to 1 MiB so byte-at-a-time uploads have bounded metadata.
#[derive(Default)]
struct Payload {
    segments: Vec<Box<[u8]>>,
    len: usize,
    capacity: usize,
}

impl Payload {
    fn next_segment(needed: usize, capacity: usize, previous: usize, limit: usize) -> usize {
        (needed - capacity)
            .max(previous.saturating_mul(2))
            .min(PAYLOAD_SEGMENT_BYTES)
            .min(limit - capacity)
    }

    fn projected_capacity(&self, needed: usize, limit: usize) -> Option<usize> {
        if needed > limit {
            return None;
        }
        let mut capacity = self.capacity;
        let mut previous = self.segments.last().map_or(0, |segment| segment.len());
        while capacity < needed {
            previous = Self::next_segment(needed, capacity, previous, limit);
            capacity += previous;
        }
        Some(capacity)
    }

    fn append(
        &mut self,
        mut bytes: &[u8],
        limit: usize,
        control_capacity: usize,
        reservation: &mut GraphicsReservation,
    ) -> Option<()> {
        let needed = self.len.checked_add(bytes.len())?;
        while !bytes.is_empty() {
            if self.len == self.capacity {
                let size = Self::next_segment(
                    needed,
                    self.capacity,
                    self.segments.last().map_or(0, |segment| segment.len()),
                    limit,
                );
                if !reservation.try_grow_to(control_capacity.checked_add(self.capacity + size)?) {
                    return None;
                }
                self.segments.try_reserve(1).ok()?;
                let mut segment = Vec::new();
                segment.try_reserve_exact(size).ok()?;
                segment.resize(size, 0);
                self.segments.push(segment.into_boxed_slice());
                self.capacity += size;
            }
            let segment = self.segments.last_mut()?;
            let used = self.len - (self.capacity - segment.len());
            let take = bytes.len().min(segment.len() - used);
            segment[used..used + take].copy_from_slice(&bytes[..take]);
            self.len += take;
            bytes = &bytes[take..];
        }
        Some(())
    }

    fn bytes(&self) -> impl Iterator<Item = u8> + Clone {
        self.segments
            .iter()
            .flat_map(|segment| segment.iter().copied())
            .take(self.len)
    }
}

#[derive(Default)]
struct QueryAcc {
    data: Acc,
    quiet: u8,
}

impl Acc {
    fn projected_bytes(&self, control: &str, payload: &str) -> Option<usize> {
        let control_bytes = if self.control.is_empty() {
            control.len()
        } else {
            0
        };
        self.control
            .len()
            .checked_add(self.payload.len)?
            .checked_add(control_bytes)?
            .checked_add(payload.len())
    }

    fn projected_capacity(
        &self,
        control: &str,
        payload: &str,
        limit: usize,
    ) -> Option<(usize, usize)> {
        let new_len = self.projected_bytes(control, payload)?;
        if new_len == 0 || new_len > limit {
            return None;
        }
        let control_capacity = if self.control.is_empty() {
            control.len()
        } else {
            self.control.capacity()
        };
        let needed = self.payload.len.checked_add(payload.len())?;
        let payload_capacity = self
            .payload
            .projected_capacity(needed, limit.checked_sub(control_capacity)?)?;
        if control_capacity.checked_add(payload_capacity)? > limit {
            return None;
        }
        Some((control_capacity, payload_capacity))
    }

    fn append(&mut self, control: &str, payload: &str, budget: &GraphicsBudget) -> bool {
        let Some((control_capacity, payload_capacity)) =
            self.projected_capacity(control, payload, budget.limits().transmission_bytes)
        else {
            return false;
        };
        let new_len = control_capacity + payload_capacity;
        if let Some(r) = self.in_flight.as_mut() {
            if !r.try_grow_to(new_len) {
                return false;
            }
        } else {
            let Some(r) = budget.reserve_in_flight(new_len) else {
                return false;
            };
            self.in_flight = Some(r);
        }
        if self.reservation.is_none() {
            let Some(r) = budget.reserve_transient_cpu(control_capacity.max(1)) else {
                return false;
            };
            self.reservation = Some(r);
        }
        if self.control.is_empty() {
            if self
                .control
                .try_reserve_exact(control_capacity - self.control.len())
                .is_err()
            {
                return false;
            }
            self.control.push_str(control);
        }
        self.payload
            .append(
                payload.as_bytes(),
                budget.limits().transmission_bytes - control_capacity,
                control_capacity,
                self.reservation.as_mut().unwrap(),
            )
            .is_some()
    }

    fn buffered_bytes(&self) -> usize {
        self.control
            .capacity()
            .saturating_add(self.payload.capacity)
    }
}

/// A `U=1` virtual placement: the image is fit into a `cols`×`rows`
/// rectangle and displayed later via Unicode placeholder cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualPlacement {
    pub placement_id: u32,
    pub cols: u32,
    pub rows: u32,
    pub z: i32,
}

/// A *relative placement* (`a=p,P=,Q=`): this placement is positioned
/// `(h, v)` cells from the top-left of its parent placement (positive = right
/// / down). Most useful with Unicode placeholders — the real image tracks a
/// placeholder that moves with the text. Render-time position resolution
/// happens in `resolve_chain` (kettle-core); this only records the relation.
/// kitty `graphics-protocol.rst:682`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelativePlacement {
    pub parent_img: u32,
    pub parent_placement: u32,
    pub h: i32,
    pub v: i32,
    pub z: i32,
    pub params: PlacementParams,
}

/// Placement selector carried from the kitty decoder to the terminal core.
///
/// Coordinates are the protocol's one-based cell coordinates. Image-number
/// selectors are resolved to an image id in [`KittyState`] before crossing
/// this boundary, because only the decoder owns image creation order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteTarget {
    /// `d=a|A` (and an omitted `d=`): physical placements still visible on
    /// the active screen. Virtual placements are deliberately excluded.
    Visible,
    /// `d=i|I` or resolved `d=n|N`.
    Image { id: u32, placement_id: Option<u32> },
    /// `d=c|C`.
    Cursor,
    /// `d=p|P`.
    Cell { x: u32, y: u32 },
    /// `d=q|Q`.
    CellAtZ { x: u32, y: u32, z: i32 },
    /// `d=r|R`.
    IdRange { first: u32, last: u32 },
    /// `d=x|X`.
    Column { x: u32 },
    /// `d=y|Y`.
    Row { y: u32 },
    /// `d=z|Z`.
    ZIndex { z: i32 },
}

/// Fully parsed kitty image-deletion request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delete {
    pub target: DeleteTarget,
    /// Uppercase selector: free image data once no placement references it.
    pub free_data: bool,
    /// Stored ids explicitly selected even when they currently have no
    /// placement (`I`, `N`, and `R` need this special case).
    pub free_candidates: Vec<u32>,
}

/// Stable identity of a named kitty placement. Anonymous (`p=0`) placements
/// intentionally share the zero id, matching the protocol's delete behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlacementKey {
    pub image_id: u32,
    pub placement_id: u32,
}

/// Return the transitive placement-deletion closure for a relative graph.
///
/// Each relation is `(child, parent)`. A parent placement id of zero follows
/// Kitty's anonymous-parent behavior: removing any placement of that image
/// removes the child. The reverse walk visits each relation at most once and
/// terminates even when malformed input left a cycle in the registry.
pub fn relative_deletion_closure(
    relations: impl IntoIterator<Item = (PlacementKey, PlacementKey)>,
    removed: impl IntoIterator<Item = PlacementKey>,
) -> HashSet<PlacementKey> {
    let mut exact_dependants: HashMap<PlacementKey, Vec<PlacementKey>> = HashMap::new();
    let mut image_dependants: HashMap<u32, Vec<PlacementKey>> = HashMap::new();
    for (child, parent) in relations {
        if parent.placement_id == 0 {
            image_dependants
                .entry(parent.image_id)
                .or_default()
                .push(child);
        } else {
            exact_dependants.entry(parent).or_default().push(child);
        }
    }

    let mut removed_keys: HashSet<PlacementKey> = removed.into_iter().collect();
    let mut pending: VecDeque<PlacementKey> = removed_keys.iter().copied().collect();
    let mut expanded_images = HashSet::new();
    while let Some(parent) = pending.pop_front() {
        if let Some(children) = exact_dependants.remove(&parent) {
            for child in children {
                if removed_keys.insert(child) {
                    pending.push_back(child);
                }
            }
        }
        if expanded_images.insert(parent.image_id)
            && let Some(children) = image_dependants.remove(&parent.image_id)
        {
            for child in children {
                if removed_keys.insert(child) {
                    pending.push_back(child);
                }
            }
        }
    }
    removed_keys
}

/// One animation frame of an image (`a=f`). `img` is the *fully composed*
/// frame (partial-rect transmissions are already blended onto their canvas).
/// Appended frames default to 40 ms. Positive `gap_ms` values set the display
/// duration; nonpositive values are skipped on playback and kept as base data.
#[derive(Debug, Clone)]
pub struct Frame {
    pub img: ImageData,
    pub gap_ms: i32,
}

/// Per-image animation control state (`a=a`), set by the client and read by
/// `current_frame` below, which the renderer's playback loop drives.
/// `current` is 1-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnimationState {
    pub current: u32,
    /// Changes on every valid explicit frame selection, including repeated c=.
    /// Snapshot consumers use it to rebase playback without resetting on gap updates.
    pub selection_serial: u64,
    /// `false` = stopped (`s=1`); `true` = running (`s=2|3`).
    pub running: bool,
    /// `s=2`: wait for more frames at the end instead of looping.
    pub loading: bool,
    /// Loop count: `0` = infinite, `n` = play `n` times (kitty `v`,
    /// normalized: `v=1`→infinite→0 here, `v=n`→`n-1`). A stop keeps it; the
    /// loops played so far live in the consumer's playback clock.
    pub loops: u32,
    /// Gap (ms) of the *root* frame (frame 1 = the base image). The root has
    /// no gap by default; `a=a,r=1,z=` or `a=f,r=1,z=` sets one.
    pub root_gap: i32,
}

impl Default for AnimationState {
    fn default() -> Self {
        AnimationState {
            current: 1,
            selection_serial: 0,
            running: false,
            loading: false,
            loops: 0,
            root_gap: 0,
        }
    }
}

/// The 0-based frame index to display *now*.
///
/// `gaps[i]` is frame `i+1`'s gap in milliseconds: `> 0` dwell that long,
/// `<= 0` *gapless* (kept as base data but never dwelt on, so skipped for
/// display — kitty `graphics-protocol.rst:909`). `gaps[0]` is the root /
/// base-image frame. Pure and deterministic so the renderer's clock is the
/// only non-testable part.
///
/// - Stopped (`s=1`): the explicitly selected `current` frame, clamped.
/// - Running: elapsed zero is the selected frame's start in the timeline. `loops == 0`
///   (kitty `v=1`) loops forever; a finite count stops on the last
///   displayable frame after that many full passes. `loading` (`s=2`)
///   never loops — it holds on the last frame waiting for more frames.
/// - No displayable frame ⇒ hold on `current`.
pub fn current_frame(gaps: &[i32], st: &AnimationState, elapsed_ms: u128) -> usize {
    playback_state(gaps, st, elapsed_ms).0
}

/// Current frame index and whether a later frame transition remains.
pub fn playback_state(gaps: &[i32], st: &AnimationState, elapsed_ms: u128) -> (usize, bool) {
    if gaps.is_empty() {
        return (0, false);
    }
    let clamp_current = || (st.current.max(1) as usize - 1).min(gaps.len() - 1);
    // Two passes over `gaps` instead of collecting the displayable frames into
    // a Vec. This runs from `Terminal::placements()` on every paint of a
    // playing animation, so a Vec would be allocated and freed every frame.
    // Pass 1 sums the total dwell and finds the last displayable (`g > 0`)
    // index; the modulo walk below re-filters `gaps` directly. A frame is
    // displayable when its gap is `> 0` (kitty `graphics-protocol.rst:909`).
    let mut total: u128 = 0;
    let mut last_shown: Option<usize> = None;
    let mut shown_count = 0usize;
    for (i, &g) in gaps.iter().enumerate() {
        if g > 0 {
            total += g as u128;
            last_shown = Some(i);
            shown_count += 1;
        }
    }
    if !st.running {
        return (clamp_current(), false);
    }
    // No displayable frame ⇒ hold on `current`. Past this `let`, `last_shown` is
    // set and `total >= 1` (every counted frame contributed `g >= 1`).
    let Some(last_shown) = last_shown else {
        return (clamp_current(), false);
    };
    let offset: u128 = gaps[..clamp_current()]
        .iter()
        .filter(|&&gap| gap > 0)
        .map(|&gap| gap as u128)
        .sum();
    let timeline_ms = elapsed_ms.saturating_add(offset);
    // Finite, non-loading loop count: freeze on the last shown frame once all
    // passes have elapsed.
    if !st.loading && st.loops > 0 && timeline_ms >= total * st.loops as u128 {
        return (last_shown, false);
    }
    // Loading mode never loops: hold the last shown frame at/after the end.
    if st.loading && timeline_ms >= total {
        return (last_shown, false);
    }
    let advancing = shown_count > 1
        && if st.loading {
            timeline_ms < total - gaps[last_shown] as u128
        } else if st.loops > 0 {
            timeline_ms < total * st.loops as u128 - gaps[last_shown] as u128
        } else {
            true
        };
    let mut t = (elapsed_ms % total + offset) % total;
    for (idx, &g) in gaps.iter().enumerate() {
        if g <= 0 {
            continue;
        }
        let g = g as u128;
        if t < g {
            return (idx, advancing);
        }
        t -= g;
    }
    (last_shown, advancing)
}

/// A capability-query result with fixed messages and an echoed numeric id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueryReply {
    pub id: u32,
    pub status: QueryStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryStatus {
    Ok,
    Invalid,
    UnsupportedMedium,
}

impl QueryReply {
    pub fn encode(self) -> String {
        let message = match self.status {
            QueryStatus::Ok => "OK",
            QueryStatus::Invalid => "EINVAL:Invalid image data",
            QueryStatus::UnsupportedMedium => "ENOTSUP:Unsupported transmission medium",
        };
        format!("\x1b_Gi={};{message}\x1b\\", self.id)
    }
}

/// A response for one command, detached from retained image data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReplyIntent {
    id: u32,
    image_number: Option<u32>,
    placement_id: Option<u32>,
    quiet: u8,
    requested: bool,
}

impl ReplyIntent {
    fn from_control(values: &HashMap<String, String>, id: u32) -> Self {
        let numeric = |key: &str| {
            values
                .get(key)
                .and_then(|value| value.parse::<u32>().ok())
                .filter(|&value| value != 0)
        };
        Self {
            id,
            image_number: numeric("I"),
            placement_id: numeric("p"),
            requested: numeric("i").is_some() || numeric("I").is_some(),
            quiet: values
                .get("q")
                .and_then(|value| value.parse().ok())
                .unwrap_or(0),
        }
    }

    fn update_quiet(&mut self, values: &HashMap<String, String>) {
        if let Some(quiet) = values
            .get("q")
            .and_then(|value| value.parse::<u8>().ok())
            .filter(|&quiet| quiet != 0)
        {
            self.quiet = quiet;
        }
    }

    fn complete(self, status: CommandStatus) -> Option<CommandReply> {
        if !self.requested || self.quiet >= 2 || (self.quiet == 1 && status == CommandStatus::Ok) {
            None
        } else {
            Some(CommandReply {
                intent: self,
                status,
                frame_number: None,
            })
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandStatus {
    Ok,
    InvalidImage,
    InvalidIdentifiers,
    InvalidPlacement,
    UnsupportedMedium,
    MissingImage,
    MissingFrame,
    InvalidFrameGeometry,
    MissingParent,
    NoSpace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandReply {
    intent: ReplyIntent,
    status: CommandStatus,
    frame_number: Option<u32>,
}

impl CommandReply {
    fn encode(self) -> String {
        let message = match self.status {
            CommandStatus::Ok => "OK",
            CommandStatus::InvalidImage => "EINVAL:Invalid image data",
            CommandStatus::InvalidIdentifiers => {
                "EINVAL:Image id and number are mutually exclusive"
            }
            CommandStatus::InvalidPlacement => "EINVAL:Invalid placement geometry",
            CommandStatus::UnsupportedMedium => "ENOTSUP:Unsupported transmission medium",
            CommandStatus::MissingImage => "ENOENT:Image not found",
            CommandStatus::MissingFrame => "ENOENT:Frame not found",
            CommandStatus::InvalidFrameGeometry => "EINVAL:Invalid frame geometry",
            CommandStatus::MissingParent => "ENOPARENT:Parent placement not found",
            CommandStatus::NoSpace => "ENOSPC:Image storage unavailable",
        };
        use std::fmt::Write;
        let mut output = String::with_capacity(128);
        write!(&mut output, "\x1b_Gi={}", self.intent.id).expect("writing to a String");
        if let Some(number) = self.intent.image_number {
            write!(&mut output, ",I={number}").expect("writing to a String");
        }
        if let Some(placement) = self.intent.placement_id {
            write!(&mut output, ",p={placement}").expect("writing to a String");
        }
        if let Some(frame) = self.frame_number {
            write!(&mut output, ",r={frame}").expect("writing to a String");
        }
        output.push(';');
        output.push_str(message);
        output.push_str("\x1b\\");
        output
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphicsReply {
    Query(QueryReply),
    Command(CommandReply),
}

impl GraphicsReply {
    pub fn encode(self) -> String {
        match self {
            Self::Query(reply) => reply.encode(),
            Self::Command(reply) => reply.encode(),
        }
    }
}

impl From<QueryReply> for GraphicsReply {
    fn from(reply: QueryReply) -> Self {
        Self::Query(reply)
    }
}

impl From<CommandReply> for GraphicsReply {
    fn from(reply: CommandReply) -> Self {
        Self::Command(reply)
    }
}

/// Completion follows the command, never an image allocation or render snapshot.
pub(crate) enum CommandCompletion {
    NoResponse,
    Partial,
    Finished(Option<CommandReply>),
    Placement(PlacementCompletion),
}

pub(crate) struct CommandResult {
    pub effect: KittyOut,
    pub completion: CommandCompletion,
}

impl CommandResult {
    fn without_response(effect: KittyOut) -> Self {
        Self {
            effect,
            completion: CommandCompletion::NoResponse,
        }
    }

    fn partial() -> Self {
        Self {
            effect: KittyOut::None,
            completion: CommandCompletion::Partial,
        }
    }

    fn refused(intent: ReplyIntent, status: CommandStatus) -> Self {
        Self {
            effect: KittyOut::None,
            completion: CommandCompletion::Finished(intent.complete(status)),
        }
    }

    fn stored(intent: ReplyIntent) -> Self {
        Self {
            effect: KittyOut::None,
            completion: CommandCompletion::Finished(intent.complete(CommandStatus::Ok)),
        }
    }

    fn animated(intent: ReplyIntent, id: u32, frame_number: Option<u32>) -> Self {
        let reply = intent.complete(CommandStatus::Ok).map(|mut reply| {
            reply.frame_number = frame_number;
            reply
        });
        Self {
            effect: KittyOut::Animate { id },
            completion: CommandCompletion::Finished(reply),
        }
    }

    fn placement(effect: KittyOut, completion: PlacementCompletion) -> Self {
        Self {
            effect,
            completion: CommandCompletion::Placement(completion),
        }
    }
}

/// Opaque pending placement result for terminal core admission.
#[derive(Debug, Clone, Copy)]
pub struct PlacementCompletion {
    intent: ReplyIntent,
    previous: PlacementPrevious,
    scope: Option<(bool, Option<u64>)>,
}

#[derive(Debug, Clone, Copy)]
enum PlacementPrevious {
    Physical,
    Virtual {
        previous: Option<VirtualPlacement>,
        attempted: VirtualPlacement,
    },
    Relative {
        previous: Option<RelativePlacement>,
        attempted: RelativePlacement,
    },
}

impl KittyState {
    pub(crate) fn finish_placement(
        &mut self,
        completion: PlacementCompletion,
        status: CommandStatus,
    ) -> Option<GraphicsReply> {
        let key = (
            completion.intent.id,
            completion.intent.placement_id.unwrap_or(0),
        );
        if status == CommandStatus::Ok {
            if key.1 != 0 {
                match completion.previous {
                    PlacementPrevious::Physical => {
                        self.virtual_placements.remove(&key);
                        self.rel.remove(&key);
                    }
                    PlacementPrevious::Virtual { .. } => {
                        self.rel.remove(&key);
                    }
                    PlacementPrevious::Relative { .. } => {
                        self.virtual_placements.remove(&key);
                    }
                }
            }
            if let PlacementPrevious::Relative { attempted, .. } = completion.previous
                && self.store.contains_key(&key.0)
            {
                // Core can reflow between decoding and admitting this placement.
                // Retain the newly accepted definition without replacing newer state.
                self.rel.entry(key).or_insert(attempted);
            }
        } else {
            match completion.previous {
                PlacementPrevious::Physical => {}
                PlacementPrevious::Virtual {
                    previous,
                    attempted,
                } if self.virtual_placements.get(&key) == Some(&attempted) => {
                    if let Some(previous) = previous {
                        self.virtual_placements.insert(key, previous);
                    } else {
                        self.virtual_placements.remove(&key);
                    }
                }
                PlacementPrevious::Relative {
                    previous,
                    attempted,
                } if self.rel.get(&key) == Some(&attempted) => {
                    if let Some(previous) = previous {
                        self.rel.insert(key, previous);
                    } else {
                        self.rel.remove(&key);
                    }
                }
                _ => {}
            }
        }
        completion.intent.complete(status).map(GraphicsReply::from)
    }
}

impl PlacementCompletion {
    pub(crate) fn bind_scope(&mut self, alternate: bool, epoch: Option<u64>) {
        self.scope = Some((alternate, epoch));
    }

    pub(crate) fn scope(&self) -> Option<(bool, Option<u64>)> {
        self.scope
    }

    pub(crate) fn reply(self, status: CommandStatus) -> Option<GraphicsReply> {
        self.intent.complete(status).map(GraphicsReply::from)
    }
}

impl KittyState {
    fn stage_placement(
        &mut self,
        id: u32,
        img: ImageData,
        values: &HashMap<String, String>,
        z: i32,
        intent: ReplyIntent,
    ) -> CommandResult {
        let dim = |key: &str| values.get(key).and_then(|value| value.parse::<u32>().ok());
        let placement = if id == 0 { 0 } else { dim("p").unwrap_or(0) };
        let virtual_placement = values.get("U").is_some_and(|value| value == "1");
        // `P` defaults to 0 like every other id: only a non-zero parent makes
        // a relative placement. An unparsable one still refuses `U=1`.
        let parent = dim("P").filter(|&parent| parent != 0);
        if virtual_placement
            && values
                .get("P")
                .is_some_and(|value| value.parse::<u32>().is_err() || parent.is_some())
        {
            return CommandResult::refused(intent, CommandStatus::InvalidPlacement);
        }
        let key = (id, placement);
        let z = values
            .get("z")
            .and_then(|value| value.parse().ok())
            .unwrap_or(z);
        if virtual_placement {
            if id == 0 {
                return CommandResult::refused(intent, CommandStatus::InvalidPlacement);
            }
            if !self.virtual_placements.contains_key(&key)
                && (placement == 0 || !self.rel.contains_key(&key))
                && self.placement_state_len() >= self.budget.limits().placements
            {
                return CommandResult::refused(intent, CommandStatus::NoSpace);
            }
            let attempted = VirtualPlacement {
                placement_id: placement,
                cols: dim("c").unwrap_or(0),
                rows: dim("r").unwrap_or(0),
                z,
            };
            let previous = self.virtual_placements.insert(key, attempted);
            return CommandResult::placement(
                KittyOut::Virtual { id, placement },
                PlacementCompletion {
                    intent,
                    previous: PlacementPrevious::Virtual {
                        previous,
                        attempted,
                    },
                    scope: None,
                },
            );
        }
        if let Some(parent_img) = parent {
            if id == 0 {
                return CommandResult::refused(intent, CommandStatus::MissingImage);
            }
            if !self.rel.contains_key(&key)
                && (placement == 0 || !self.virtual_placements.contains_key(&key))
                && self.placement_state_len() >= self.budget.limits().placements
            {
                return CommandResult::refused(intent, CommandStatus::NoSpace);
            }
            let offset = |key: &str| {
                values
                    .get(key)
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0)
            };
            let attempted = RelativePlacement {
                parent_img,
                parent_placement: dim("Q").unwrap_or(0),
                h: offset("H"),
                v: offset("V"),
                z,
                params: placement_params(values),
            };
            let previous = self.rel.insert(key, attempted);
            return CommandResult::placement(
                KittyOut::Relative { id, placement },
                PlacementCompletion {
                    intent,
                    previous: PlacementPrevious::Relative {
                        previous,
                        attempted,
                    },
                    scope: None,
                },
            );
        }
        CommandResult::placement(
            KittyOut::Place(Placed {
                img,
                id: (id != 0).then_some(id),
                placement_id: placement,
                z,
                geometry: PlacementGeometry::Kitty(placement_params(values)),
                completion: None,
            }),
            PlacementCompletion {
                intent,
                previous: PlacementPrevious::Physical,
                scope: None,
            },
        )
    }
}

/// What a kitty APC resolved to.
pub enum KittyOut {
    None,
    Query(QueryReply),
    Place(Placed),
    Delete(Delete),
    /// A virtual placement was (re)registered for image `id`; nothing is
    /// drawn now — the renderer composites it where placeholder cells appear.
    Virtual {
        id: u32,
        placement: u32,
    },
    /// An animation frame was transmitted or the animation control state
    /// changed for image `id`; nothing is drawn at the cursor — the caller
    /// snapshots `frames`/`animation` and runs the playback clock.
    Animate {
        id: u32,
    },
    /// A relative placement was registered for `(id, placement)`; nothing is
    /// drawn at the cursor — its position is derived from the parent
    /// placement at render time.
    Relative {
        id: u32,
        placement: u32,
    },
}

/// Parsed control metadata borrowing the sequence payload.
pub(crate) struct Command<'a> {
    control: &'a str,
    payload: &'a str,
    values: HashMap<String, String>,
}

impl<'a> Command<'a> {
    pub(crate) fn parse(body: &'a str) -> Option<Self> {
        let (control, payload) = body.split_once(';').unwrap_or((body, ""));
        if control.len() > 4096 {
            return None;
        }
        Some(Self {
            control,
            payload,
            values: parse_control(control),
        })
    }
}

/// A decoded transmission staged before retained-scope admission.
pub(crate) struct PendingTransmit {
    id: u32,
    first: HashMap<String, String>,
    z: i32,
    created: u64,
    img: ImageData,
    reply: ReplyIntent,
}

/// Buffer-local uploads, images, placements, and animation state.
pub struct KittyState {
    in_flight: HashMap<u32, Acc>,
    store: HashMap<u32, ImageData>,
    /// Optional client image number and creation order, keyed by stored image id.
    image_metadata: HashMap<u32, (Option<u32>, u64)>,
    pending_transmit: Option<PendingTransmit>,
    next_generated_id: u32,
    virtual_placements: HashMap<(u32, u32), VirtualPlacement>,
    /// The single in-flight `a=f` frame transmission (`id`, accumulator).
    /// Continuation chunks omit `i=`, so a slot — not an id map — is right;
    /// the protocol only allows one transmission in flight at a time.
    frame_in_flight: Option<(u32, Acc)>,
    query_in_flight: Option<QueryAcc>,
    /// Animation frames appended after the root image, per image id.
    frames: HashMap<u32, Vec<Frame>>,
    /// Animation control state per image id (`a=a`).
    anim: HashMap<u32, AnimationState>,
    /// Relative placements, keyed by `(image id, placement id)`.
    rel: HashMap<(u32, u32), RelativePlacement>,
    /// Single-command retransmission image predecoded while checking validity
    /// in `retire_retransmission`, consumed immediately by `feed_command`.
    predecoded_retransmission: Option<(u32, ImageData)>,
    /// The stored image a completed multi-chunk retransmission retired in
    /// `feed_command`, until the caller takes it.
    completed_retirement: Option<Delete>,
    budget: GraphicsBudget,
}

impl Default for KittyState {
    fn default() -> Self {
        Self::new(GraphicsBudget::default())
    }
}

impl KittyState {
    pub(crate) fn new(budget: GraphicsBudget) -> Self {
        Self {
            in_flight: HashMap::new(),
            store: HashMap::new(),
            image_metadata: HashMap::new(),
            pending_transmit: None,
            next_generated_id: u32::MAX,
            virtual_placements: HashMap::new(),
            frame_in_flight: None,
            query_in_flight: None,
            frames: HashMap::new(),
            anim: HashMap::new(),
            rel: HashMap::new(),
            predecoded_retransmission: None,
            completed_retirement: None,
            budget,
        }
    }

    pub(crate) fn is_query(&self, body: &str) -> bool {
        let control = body.split_once(';').map_or(body, |(control, _)| control);
        if control.len() > 4096 {
            return false;
        }
        self.is_query_control(&parse_control(control))
    }

    fn is_query_control(&self, kv: &HashMap<String, String>) -> bool {
        kv.get("a").is_some_and(|action| action == "q")
            || (self.query_in_flight.is_some()
                && !kv.contains_key("a")
                && !kv.contains_key("i")
                && !kv.contains_key("I"))
    }

    fn query(
        &mut self,
        control: &str,
        payload: &str,
        current: HashMap<String, String>,
    ) -> KittyOut {
        if current.get("a").is_some_and(|action| action == "q") {
            self.query_in_flight = None;
        }
        let first_control = self
            .query_in_flight
            .as_ref()
            .map(|acc| parse_control(&acc.data.control));
        let first = first_control.as_ref().unwrap_or(&current);
        let id = first
            .get("i")
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let quiet = current
            .get("q")
            .and_then(|value| value.parse::<u8>().ok())
            .filter(|&quiet| quiet != 0)
            .unwrap_or_else(|| self.query_in_flight.as_ref().map_or(0, |acc| acc.quiet));
        let reply = |status| {
            if quiet >= 2 || (quiet == 1 && status == QueryStatus::Ok) {
                KittyOut::None
            } else {
                KittyOut::Query(QueryReply { id, status })
            }
        };
        if id == 0 {
            self.query_in_flight = None;
            return KittyOut::None;
        }
        if first.contains_key("I") {
            self.query_in_flight = None;
            return reply(QueryStatus::Invalid);
        }
        let payload = payload.trim();
        if self.query_in_flight.is_none()
            && self.budget.in_flight_usage().0 >= self.budget.limits().in_flight_slots
            || !self.in_flight_append_fits(
                self.query_in_flight.as_ref().map(|acc| &acc.data),
                control,
                payload,
            )
        {
            self.query_in_flight = None;
            return reply(QueryStatus::Invalid);
        }
        let acc = self.query_in_flight.get_or_insert_with(QueryAcc::default);
        acc.quiet = quiet;
        let accepted = acc.data.append(control, payload, &self.budget);
        if !accepted {
            self.query_in_flight = None;
            return reply(QueryStatus::Invalid);
        }
        if current.get("m").is_some_and(|value| value == "1") {
            return KittyOut::None;
        }
        let acc = self
            .query_in_flight
            .take()
            .expect("accepted query accumulator");
        let status = if first.get("t").is_some_and(|medium| medium != "d") {
            QueryStatus::UnsupportedMedium
        } else if decode_acc_with_budget(acc.data, &self.budget.query_scope()).is_ok() {
            QueryStatus::Ok
        } else {
            QueryStatus::Invalid
        };
        reply(status)
    }

    /// Feed one APC `G` body (between `ESC _ G` and `ESC \`).
    pub fn feed(&mut self, body: &str) -> KittyOut {
        let Some(command) = Command::parse(body) else {
            return KittyOut::None;
        };
        self.retire_retransmission(&command);
        let mut result = self.feed_command(command);
        // The state already applied it; only the extractor forwards it.
        self.completed_retirement = None;
        if let Some(pending) = self.pending_transmit.take() {
            if let Some(request) = self.quota_request(&pending) {
                let Some(victims) = request.plan(&[]) else {
                    return KittyOut::None;
                };
                self.reclaim_quota(&victims, false);
            }
            result = self.complete_transmit(pending);
        }
        if let CommandCompletion::Placement(completion) = result.completion {
            self.finish_placement(completion, CommandStatus::Ok);
        }
        result.effect
    }

    pub(crate) fn is_query_command(&self, command: &Command<'_>) -> bool {
        self.is_query_control(&command.values)
    }

    pub(crate) fn retire_retransmission(&mut self, command: &Command<'_>) -> Option<Delete> {
        self.predecoded_retransmission = None;
        let kv = &command.values;
        if self.is_query_control(kv)
            || !matches!(kv.get("a").map(String::as_str).unwrap_or("t"), "t" | "T")
            || kv
                .get("I")
                .and_then(|value| value.parse::<u32>().ok())
                .is_some_and(|number| number != 0)
        {
            return None;
        }
        let id = kv.get("i")?.parse::<u32>().ok()?;
        if id == 0 || !self.store.contains_key(&id) || self.in_flight.contains_key(&id) {
            return None;
        }
        let cancels_frame = self
            .frame_in_flight
            .as_ref()
            .is_some_and(|(frame_id, _)| *frame_id == id);
        if kv.get("t").is_some_and(|medium| medium != "d") {
            return None;
        }
        match kv.get("f").map(String::as_str).unwrap_or("32") {
            "100" => {}
            fmt @ ("32" | "24") => {
                let w = kv.get("s")?.parse::<u32>().ok()?;
                let h = kv.get("v")?.parse::<u32>().ok()?;
                if w == 0
                    || h == 0
                    || w > crate::image::MAX_IMAGE_DIM
                    || h > crate::image::MAX_IMAGE_DIM
                {
                    return None;
                }
                let rgba_len = rgba_bytes(w, h)?;
                if rgba_len > self.budget.limits().image_bytes {
                    return None;
                }
                if fmt == "24" {
                    u64::from(w)
                        .checked_mul(u64::from(h))
                        .and_then(|pixels| pixels.checked_mul(3))
                        .and_then(|bytes| usize::try_from(bytes).ok())?;
                }
            }
            _ => return None,
        }
        let payload = command.payload.trim();
        if self
            .budget
            .in_flight_usage()
            .0
            .saturating_sub(usize::from(cancels_frame))
            >= self.budget.limits().in_flight_slots
            || !self.in_flight_append_fits(None, command.control, payload)
        {
            return None;
        }
        // A multi-chunk transfer (`m=1`) leaves the stored image, its frames,
        // animation and placements alone: `feed_command` retires them once the
        // final chunk decodes, so a failed or abandoned upload keeps them.
        // Both images are charged meanwhile. Kitty frees the old one here.
        // The image's own partial frame upload is cancelled now, or its
        // anonymous continuation chunks would take this upload's.
        if kv.get("m").map(String::as_str) == Some("1") {
            if cancels_frame {
                self.frame_in_flight = None;
            }
            return None;
        }
        // Single-command retransmissions carry their full payload in this frame,
        // so validate decoding before retiring any previously stored image.
        // Retiring only frees process CPU bytes (retained images/frames), never
        // transient CPU or per-image limits, and cannot help when other
        // terminals hold the rest of the process CPU budget.
        let temporary = self.budget.query_scope();
        let img = crate::decode_base64::decode(payload, &temporary)
            .and_then(|(raw, reservation)| {
                decode_raw_with_budget(kv.clone(), raw, reservation, &temporary)
            })
            .ok()?;
        let delete = self.retire_stored_image(id);
        self.predecoded_retransmission = Some((id, img));
        Some(delete)
    }

    /// Delete a stored image that a transmission replaces, with its frames,
    /// animation state, placements and any partial frame upload for it.
    fn retire_stored_image(&mut self, id: u32) -> Delete {
        let delete = Delete {
            target: DeleteTarget::Image {
                id,
                placement_id: None,
            },
            free_data: true,
            free_candidates: vec![id],
        };
        self.apply_nonspatial_delete(&delete);
        if self
            .frame_in_flight
            .as_ref()
            .is_some_and(|(frame_id, _)| *frame_id == id)
        {
            self.frame_in_flight = None;
        }
        delete
    }

    /// The retirement `feed_command` applied when a multi-chunk
    /// retransmission completed, for the extractor to publish before the
    /// replacement is admitted.
    pub(crate) fn take_completed_retirement(&mut self) -> Option<Delete> {
        self.completed_retirement.take()
    }

    pub(crate) fn feed_command(&mut self, command: Command<'_>) -> CommandResult {
        let predecoded = self.predecoded_retransmission.take();
        self.completed_retirement = None;
        let Command {
            control,
            payload,
            values: kv,
        } = command;
        if self.is_query_control(&kv) {
            return CommandResult::without_response(self.query(control, payload, kv));
        }
        // Zero means the identifier was not supplied.
        let explicit_id = kv
            .get("i")
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|&id| id != 0);
        let image_number = kv
            .get("I")
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|&number| number != 0);
        // Continuation chunks carry only `m` (no `a`, `i`, or `I`); route
        // them to the active frame accumulator first.
        let action = match kv.get("a") {
            Some(a) => a.as_str(),
            None if self.frame_in_flight.is_some()
                && explicit_id.is_none()
                && image_number.is_none() =>
            {
                "f"
            }
            None => "t",
        };
        let z = kv.get("z").and_then(|v| v.parse().ok()).unwrap_or(0i32);

        let dim = |k: &str| kv.get(k).and_then(|v| v.parse::<u32>().ok());

        // Reject conflicting identifiers before applying command side effects.
        if explicit_id.is_some() && image_number.is_some() {
            return CommandResult::refused(
                ReplyIntent::from_control(&kv, explicit_id.unwrap_or(0)),
                CommandStatus::InvalidIdentifiers,
            );
        }

        // Control-only ops are never chunked.
        if action == "d" {
            // Accepted delete commands abort a partial upload, even when the
            // delete selector targets another image.
            self.in_flight.clear();
            self.frame_in_flight = None;
            self.query_in_flight = None;

            let selector = kv
                .get("d")
                .and_then(|value| value.as_bytes().first().copied())
                .unwrap_or(b'a');
            // `d=f|F`: delete one animation frame (`r=`, default root).
            if matches!(selector, b'f' | b'F') {
                let Some(id) = explicit_id.or_else(|| {
                    image_number.and_then(|number| self.newest_image_with_number(number))
                }) else {
                    // Kitty rejects frame deletion without an image id/number.
                    return CommandResult::without_response(KittyOut::None);
                };
                if !self.store.contains_key(&id) {
                    return CommandResult::without_response(KittyOut::None);
                }
                let extra_count = self.frames.get(&id).map_or(0, Vec::len);
                if extra_count == 0 {
                    if selector == b'F' {
                        // With only the root frame, uppercase F deletes the
                        // image itself (and therefore all its placements).
                        let delete = Delete {
                            target: DeleteTarget::Image {
                                id,
                                placement_id: None,
                            },
                            free_data: true,
                            free_candidates: vec![id],
                        };
                        self.apply_nonspatial_delete(&delete);
                        return CommandResult::without_response(KittyOut::Delete(delete));
                    }
                    return CommandResult::without_response(KittyOut::None);
                }

                let requested = dim("r").unwrap_or(0);
                let frame_number = if requested == 0 {
                    1
                } else {
                    requested.min(extra_count as u32 + 1)
                };
                let removed_index = frame_number as usize - 1;
                if removed_index == 0 {
                    let promoted = match self.frames.get_mut(&id) {
                        Some(frames) if !frames.is_empty() => frames.remove(0),
                        _ => return CommandResult::without_response(KittyOut::None),
                    };
                    self.store.insert(id, promoted.img);
                    self.anim.entry(id).or_default().root_gap = promoted.gap_ms;
                } else if let Some(frames) = self.frames.get_mut(&id) {
                    frames.remove(removed_index - 1);
                }
                if self.frames.get(&id).is_some_and(Vec::is_empty) {
                    self.frames.remove(&id);
                }

                if let Some(state) = self.anim.get_mut(&id) {
                    let current_index = state.current.saturating_sub(1) as usize;
                    let last_index = extra_count - 1;
                    let current_index = if current_index > last_index {
                        last_index
                    } else if removed_index < current_index {
                        current_index - 1
                    } else {
                        current_index
                    };
                    state.current = current_index as u32 + 1;
                }
                return CommandResult::without_response(KittyOut::Animate { id });
            }

            let placement_id = dim("p").filter(|&value| value != 0);
            let free_data = selector.is_ascii_uppercase();
            let target = match selector.to_ascii_lowercase() {
                b'a' => DeleteTarget::Visible,
                b'i' => {
                    let Some(id) = explicit_id else {
                        return CommandResult::without_response(KittyOut::None);
                    };
                    DeleteTarget::Image { id, placement_id }
                }
                b'n' => {
                    let Some(id) =
                        image_number.and_then(|number| self.newest_image_with_number(number))
                    else {
                        return CommandResult::without_response(KittyOut::None);
                    };
                    DeleteTarget::Image { id, placement_id }
                }
                b'c' => DeleteTarget::Cursor,
                b'p' => DeleteTarget::Cell {
                    x: dim("x").unwrap_or(0),
                    y: dim("y").unwrap_or(0),
                },
                b'q' => DeleteTarget::CellAtZ {
                    x: dim("x").unwrap_or(0),
                    y: dim("y").unwrap_or(0),
                    z,
                },
                b'r' => DeleteTarget::IdRange {
                    first: dim("x").unwrap_or(0),
                    last: dim("y").unwrap_or(0),
                },
                b'x' => DeleteTarget::Column {
                    x: dim("x").unwrap_or(0),
                },
                b'y' => DeleteTarget::Row {
                    y: dim("y").unwrap_or(0),
                },
                b'z' => DeleteTarget::ZIndex { z },
                _ => return CommandResult::without_response(KittyOut::None),
            };

            let free_candidates = if free_data {
                match target {
                    DeleteTarget::Image { id, .. } => vec![id],
                    DeleteTarget::IdRange { first, last } => self
                        .store
                        .keys()
                        .copied()
                        .filter(|id| first <= *id && *id <= last)
                        .collect(),
                    _ => Vec::new(),
                }
            } else {
                Vec::new()
            };
            let delete = Delete {
                target,
                free_data,
                free_candidates,
            };
            self.apply_nonspatial_delete(&delete);
            return CommandResult::without_response(KittyOut::Delete(delete));
        }

        let id = match (explicit_id, image_number) {
            (Some(id), None) => id,
            (None, Some(number)) if matches!(action, "t" | "T" | "q") => self
                .in_flight_id_for_number(number)
                .unwrap_or_else(|| self.allocate_generated_id()),
            (None, Some(number)) => self.newest_image_with_number(number).unwrap_or(0),
            (None, None) if action == "f" => self
                .frame_in_flight
                .as_ref()
                .map(|(id, _)| *id)
                .unwrap_or(0),
            (None, None) if self.in_flight.len() == 1 => {
                self.in_flight.keys().next().copied().unwrap_or(0)
            }
            _ => 0,
        };
        if action == "a" {
            let intent = ReplyIntent::from_control(&kv, id);
            if !self.store.contains_key(&id) {
                return CommandResult::refused(intent, CommandStatus::MissingImage);
            }
            let last = self
                .frames
                .get(&id)
                .map_or(1, |frames| frames.len() as u32 + 1);
            // Only existing roots acquire playback state; updates keep the
            // existing slot when the configured image count is full.
            if !self.anim.contains_key(&id) && self.anim.len() >= self.budget.limits().placements {
                return CommandResult::without_response(KittyOut::None);
            }
            let st = self.anim.entry(id).or_default();
            if let Some(c) = dim("c").filter(|&frame| frame != 0 && frame <= last) {
                st.current = c;
                st.selection_serial = st.selection_serial.wrapping_add(1);
            }
            match kv.get("s").and_then(|v| v.parse::<u32>().ok()) {
                // Stopping resets the loops played so far, which the playback
                // clock counts: running again restarts it. The loop count the
                // client set with `v` stays.
                Some(1) => {
                    st.running = false;
                    st.loading = false;
                }
                Some(2) => {
                    st.running = true;
                    st.loading = true;
                }
                Some(3) => {
                    st.running = true;
                    st.loading = false;
                }
                _ => {}
            }
            if let Some(v) = kv.get("v").and_then(|v| v.parse::<u32>().ok())
                && v != 0
            {
                st.loops = if v == 1 { 0 } else { v - 1 };
            }
            // `r` + `z`: set the gap of an existing 1-based frame. `r=1` is
            // the root frame (base image); `r>=2` is `frames[r-2]`.
            if z != 0
                && let Some(r) = dim("r")
            {
                if r == 1 {
                    // The saturation gate above admitted `id`, so this `entry`
                    // can't grow `anim`.
                    self.anim.entry(id).or_default().root_gap = z;
                } else if r >= 2
                    && let Some(fr) = self
                        .frames
                        .get_mut(&id)
                        .and_then(|f| f.get_mut(r as usize - 2))
                {
                    fr.gap_ms = z;
                }
            }
            return CommandResult::without_response(KittyOut::Animate { id });
        }
        if action == "c" {
            return self.compose_frame(id, &kv);
        }
        if action == "f" {
            return self.transmit_frame(id, control, payload, &kv);
        }
        if action == "p" {
            let intent = ReplyIntent::from_control(&kv, id);
            return match self.store.get(&id).cloned() {
                Some(img) => self.stage_placement(id, img, &kv, z, intent),
                None => CommandResult::refused(intent, CommandStatus::MissingImage),
            };
        }

        if !matches!(action, "t" | "T") {
            return CommandResult::without_response(KittyOut::None);
        }

        // Transmit (optionally + display): only the *first* chunk carries the
        // full control; continuation chunks carry just `m` (and maybe `q`).
        let mut intent = self
            .in_flight
            .get(&id)
            .and_then(|acc| acc.reply)
            .unwrap_or_else(|| ReplyIntent::from_control(&kv, id));
        intent.update_quiet(&kv);
        let more = kv.get("m").map(|v| v == "1").unwrap_or(false);
        // Refuse new transmissions once the in-flight map
        // is saturated. A continuation chunk for an existing slot is
        // always allowed — only brand-new ids count against the cap.
        if !self.in_flight.contains_key(&id)
            && self.budget.in_flight_usage().0 >= self.budget.limits().in_flight_slots
        {
            return CommandResult::refused(intent, CommandStatus::NoSpace);
        }
        let payload = payload.trim();
        if !self.in_flight_append_fits(self.in_flight.get(&id), control, payload) {
            self.in_flight.remove(&id);
            return CommandResult::refused(intent, CommandStatus::NoSpace);
        }
        if !more
            && !self.in_flight.contains_key(&id)
            && let Some((pre_id, mut img)) = predecoded
            && pre_id == id
        {
            if kv.get("t").is_some_and(|medium| medium != "d") {
                return CommandResult::refused(intent, CommandStatus::UnsupportedMedium);
            }
            let Some(created) = self.budget.next_image_order() else {
                return CommandResult::refused(intent, CommandStatus::NoSpace);
            };
            if !img.stamp_kitty_creation(created) {
                return CommandResult::refused(intent, CommandStatus::NoSpace);
            }
            self.pending_transmit = Some(PendingTransmit {
                id,
                first: kv,
                z,
                created,
                img,
                reply: intent,
            });
            return CommandResult::partial();
        }
        let accepted = {
            let budget = self.budget.clone();
            let acc = self.in_flight.entry(id).or_default();
            acc.reply = Some(intent);
            acc.append(control, payload, &budget)
        };
        // Per-slot cap. Also enforce the global cap across all slots so
        // concurrent large transmissions can't sum past `in_flight_bytes`.
        // Either breach drops this slot.
        if !accepted || self.in_flight_bytes() > self.budget.limits().in_flight_bytes {
            self.in_flight.remove(&id);
            return CommandResult::refused(intent, CommandStatus::NoSpace);
        }
        if more {
            return CommandResult::partial();
        }
        let acc = self.in_flight.remove(&id).unwrap_or_default();
        let first = parse_control(&acc.control);
        if first.get("t").is_some_and(|medium| medium != "d") {
            return CommandResult::refused(intent, CommandStatus::UnsupportedMedium);
        }
        let temporary = self.budget.query_scope();
        let mut img = match decode_acc_with_budget(acc, &temporary) {
            Ok(img) => img,
            Err(error) => return CommandResult::refused(intent, decode_status(error)),
        };
        let Some(created) = self.budget.next_image_order() else {
            return CommandResult::refused(intent, CommandStatus::NoSpace);
        };
        if !img.stamp_kitty_creation(created) {
            return CommandResult::refused(intent, CommandStatus::NoSpace);
        }
        // Retire the image this replaces only now that the replacement has
        // decoded; a failed decode returned above and left it in place.
        if id != 0 && self.store.contains_key(&id) {
            self.completed_retirement = Some(self.retire_stored_image(id));
        }
        self.pending_transmit = Some(PendingTransmit {
            id,
            first,
            z,
            created,
            img,
            reply: intent,
        });
        CommandResult::partial()
    }

    pub(crate) fn take_pending_transmit(&mut self) -> Option<PendingTransmit> {
        self.pending_transmit.take()
    }

    pub(crate) fn quota_request(
        &self,
        pending: &PendingTransmit,
    ) -> Option<crate::quota::QuotaRequest> {
        use crate::quota::{QuotaIdentity, QuotaKey, QuotaNeed, QuotaRequest};
        let needed_bytes = self
            .budget
            .retained_cpu_bytes()
            .saturating_add(pending.img.byte_len())
            .saturating_sub(self.budget.limits().retained_bytes);
        let needed_slot = pending.id != 0
            && !self.store.contains_key(&pending.id)
            && self.store.len() >= self.budget.limits().placements;
        if needed_bytes == 0 && !needed_slot {
            return None;
        }
        let mut request = QuotaRequest {
            images: Vec::new(),
            owners: Vec::new(),
            needed_bytes: QuotaNeed::Upload {
                budget: self.budget.clone(),
                incoming_bytes: pending.img.byte_len(),
            },
            needed_slot,
            protected: QuotaKey {
                inactive: false,
                image: QuotaIdentity::Named(pending.id),
            },
        };
        self.append_quota_metadata(false, &mut request);
        Some(request)
    }

    pub(crate) fn append_quota_metadata(
        &self,
        inactive: bool,
        request: &mut crate::quota::QuotaRequest,
    ) {
        use crate::quota::{QuotaIdentity, QuotaImage, QuotaKey, QuotaOwner};
        let placed: HashSet<_> = self
            .virtual_placements
            .keys()
            .chain(self.rel.keys())
            .map(|&(id, _)| id)
            .collect();
        // In id order, so the same images make the same request: the maps'
        // own order differs from one extractor to the next.
        let mut stored: Vec<_> = self.store.iter().collect();
        stored.sort_unstable_by_key(|&(&id, _)| id);
        for (&id, img) in stored {
            let key = QuotaKey {
                inactive,
                image: QuotaIdentity::Named(id),
            };
            if let Some(&(_, created)) = self.image_metadata.get(&id) {
                request.images.push(QuotaImage { key, created });
            }
            request
                .owners
                .push(QuotaOwner::new(key, img, placed.contains(&id)));
        }
        let mut animated: Vec<_> = self.frames.iter().collect();
        animated.sort_unstable_by_key(|&(&id, _)| id);
        for (&id, frames) in animated {
            let key = QuotaKey {
                inactive,
                image: QuotaIdentity::Named(id),
            };
            request.owners.extend(
                frames
                    .iter()
                    .map(|frame| QuotaOwner::new(key, &frame.img, false)),
            );
        }
    }

    pub(crate) fn reclaim_quota(&mut self, victims: &[crate::quota::QuotaKey], inactive: bool) {
        use crate::quota::QuotaIdentity;
        let ids: HashSet<_> = victims
            .iter()
            .filter_map(|key| match key.image {
                QuotaIdentity::Named(id) if key.inactive == inactive => Some(id),
                _ => None,
            })
            .collect();
        if ids.is_empty() {
            return;
        }
        let removed: Vec<_> = self
            .virtual_placements
            .keys()
            .chain(self.rel.keys())
            .filter_map(|&(image_id, placement_id)| {
                ids.contains(&image_id).then_some(PlacementKey {
                    image_id,
                    placement_id,
                })
            })
            .chain(
                self.rel
                    .iter()
                    .filter_map(|(&(image_id, placement_id), relative)| {
                        ids.contains(&relative.parent_img).then_some(PlacementKey {
                            image_id,
                            placement_id,
                        })
                    }),
            )
            .collect();
        self.remove_placement_keys(&removed, true);
        self.store.retain(|id, _| !ids.contains(id));
        self.image_metadata.retain(|id, _| !ids.contains(id));
        self.frames.retain(|id, _| !ids.contains(id));
        self.anim.retain(|id, _| !ids.contains(id));
        if self
            .frame_in_flight
            .as_ref()
            .is_some_and(|(id, _)| ids.contains(id))
        {
            self.frame_in_flight = None;
        }
    }

    pub(crate) fn complete_transmit(&mut self, pending: PendingTransmit) -> CommandResult {
        let PendingTransmit {
            id,
            first,
            z,
            created,
            mut img,
            reply,
        } = pending;
        if (id != 0
            && !self.store.contains_key(&id)
            && self.store.len() >= self.budget.limits().placements)
            || !img.try_move_to_scope(&self.budget)
        {
            return CommandResult::refused(reply, CommandStatus::NoSpace);
        }
        if id != 0 {
            self.store.insert(id, img.clone());
            let number = first
                .get("I")
                .and_then(|v| v.parse().ok())
                .filter(|&number| number != 0);
            self.image_metadata.insert(id, (number, created));
        }
        if first.get("U").is_some_and(|value| value == "1")
            || first.get("a").is_some_and(|value| value == "T")
        {
            self.stage_placement(id, img, &first, z, reply)
        } else {
            CommandResult::stored(reply)
        }
    }

    /// A stored image by id (for compositing Unicode-placeholder cells).
    pub fn image(&self, id: u32) -> Option<&ImageData> {
        self.store.get(&id)
    }

    /// A registered virtual placement for an image/placement id pair.
    pub fn virtual_placement(&self, id: u32, placement: u32) -> Option<&VirtualPlacement> {
        self.virtual_placements.get(&(id, placement))
    }

    /// Animation frames appended to an image (root frame is the base image
    /// itself and is not included here), in transmit order.
    pub fn frames(&self, id: u32) -> &[Frame] {
        self.frames.get(&id).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// Animation control state for an image id, if the client set any.
    pub fn animation(&self, id: u32) -> Option<&AnimationState> {
        self.anim.get(&id)
    }

    /// The relative-placement relation for `(image id, placement id)`.
    pub fn relative_placement(&self, id: u32, placement: u32) -> Option<&RelativePlacement> {
        self.rel.get(&(id, placement))
    }

    /// Clear placements whose position depends on a concrete grid-row anchor.
    ///
    /// Physical placements are owned by `kettle-core`; this state only needs
    /// to forget relative-placement relations. Transmitted image data,
    /// animation frames, and Unicode virtual-placement prototypes remain
    /// valid across text reflow.
    pub(crate) fn clear_relative_placements(&mut self) {
        self.rel.clear();
    }

    fn newest_image_with_number(&self, number: u32) -> Option<u32> {
        self.image_metadata
            .iter()
            .filter_map(|(&id, &(candidate, serial))| {
                (candidate == Some(number) && self.store.contains_key(&id)).then_some((serial, id))
            })
            .max_by_key(|&(serial, _)| serial)
            .map(|(_, id)| id)
    }

    fn in_flight_id_for_number(&self, number: u32) -> Option<u32> {
        self.in_flight.iter().find_map(|(&id, acc)| {
            parse_control(&acc.control)
                .get("I")
                .and_then(|value| value.parse::<u32>().ok())
                .filter(|&candidate| candidate == number)
                .map(|_| id)
        })
    }

    fn allocate_generated_id(&mut self) -> u32 {
        // At most a few hundred ids can be retained by the graphics limits,
        // so a bounded probe over the occupied set always finds a free id.
        let probes = self
            .store
            .len()
            .saturating_add(self.in_flight.len())
            .saturating_add(2);
        for _ in 0..probes {
            let candidate = self.next_generated_id;
            self.next_generated_id = self.next_generated_id.wrapping_sub(1);
            if candidate != 0
                && !self.store.contains_key(&candidate)
                && !self.in_flight.contains_key(&candidate)
            {
                return candidate;
            }
        }
        0
    }

    /// Apply the selector portions whose placement identities are known in
    /// the decoder. Spatial selectors are completed by kettle-core and fed
    /// back through [`Self::apply_delete_result`].
    fn apply_nonspatial_delete(&mut self, delete: &Delete) {
        let selected = |image_id: u32, placement_id: u32| match delete.target {
            DeleteTarget::Image {
                id,
                placement_id: wanted,
            } => image_id == id && wanted.is_none_or(|wanted| wanted == placement_id),
            DeleteTarget::IdRange { first, last } => first <= image_id && image_id <= last,
            _ => false,
        };

        let mut removed: Vec<PlacementKey> = self
            .virtual_placements
            .keys()
            .chain(self.rel.keys())
            .filter_map(|&(image_id, placement_id)| {
                selected(image_id, placement_id).then_some(PlacementKey {
                    image_id,
                    placement_id,
                })
            })
            .collect();
        // Deleting every placement of an image/range also invalidates
        // relatives parented to any of those placements, including parents
        // that were ordinary (and therefore are not tracked in KittyState).
        let parent_image_selected = |parent: u32| match delete.target {
            DeleteTarget::Image {
                id,
                placement_id: None,
            } => parent == id,
            DeleteTarget::IdRange { first, last } => first <= parent && parent <= last,
            _ => false,
        };
        removed.extend(
            self.rel
                .iter()
                .filter_map(|(&(image_id, placement_id), relative)| {
                    parent_image_selected(relative.parent_img).then_some(PlacementKey {
                        image_id,
                        placement_id,
                    })
                }),
        );
        self.remove_placement_keys(&removed, true);

        let can_free_eagerly = matches!(
            delete.target,
            DeleteTarget::Image {
                placement_id: None,
                ..
            } | DeleteTarget::IdRange { .. }
        );
        if delete.free_data && can_free_eagerly {
            for &id in &delete.free_candidates {
                self.free_image_data(id);
            }
        }
    }

    pub(crate) fn apply_delete_result(
        &mut self,
        removed: &[PlacementKey],
        freed_image_ids: &[u32],
    ) {
        // The terminal core reports physical placements selected by cursor,
        // cell, row/column, z-index, or visible-screen geometry. Virtual refs
        // are excluded from all those selectors. In particular, an anonymous
        // physical and anonymous virtual placement can both use `(id, p=0)`,
        // so key equality must not erase the virtual ref here. Non-spatial
        // id/range deletion already removed virtual refs eagerly above.
        self.remove_placement_keys(removed, false);
        for &id in freed_image_ids {
            self.free_image_data(id);
        }
    }

    fn remove_placement_keys(&mut self, removed: &[PlacementKey], remove_virtual: bool) {
        if removed.is_empty() {
            return;
        }
        let initial_removed: HashSet<PlacementKey> = removed.iter().copied().collect();
        if remove_virtual {
            self.virtual_placements
                .retain(|&(image_id, placement_id), _| {
                    !initial_removed.contains(&PlacementKey {
                        image_id,
                        placement_id,
                    })
                });
        }

        let removed_keys = relative_deletion_closure(
            self.rel
                .iter()
                .map(|(&(image_id, placement_id), relative)| {
                    (
                        PlacementKey {
                            image_id,
                            placement_id,
                        },
                        PlacementKey {
                            image_id: relative.parent_img,
                            placement_id: relative.parent_placement,
                        },
                    )
                }),
            initial_removed,
        );
        self.rel.retain(|&(image_id, placement_id), _| {
            !removed_keys.contains(&PlacementKey {
                image_id,
                placement_id,
            })
        });
    }

    fn free_image_data(&mut self, id: u32) {
        self.store.remove(&id);
        self.image_metadata.remove(&id);
        self.frames.remove(&id);
        self.anim.remove(&id);
        self.virtual_placements
            .retain(|&(image_id, _), _| image_id != id);
        self.rel
            .retain(|&(image_id, _), relative| image_id != id && relative.parent_img != id);
    }

    /// Total buffered upload bytes across both screen namespaces.
    fn in_flight_bytes(&self) -> usize {
        self.budget.in_flight_usage().1
    }

    fn in_flight_append_fits(&self, slot: Option<&Acc>, control: &str, payload: &str) -> bool {
        let old_slot_bytes = slot.map_or(0, Acc::buffered_bytes);
        let empty = Acc::default();
        let new_slot_bytes = slot
            .unwrap_or(&empty)
            .projected_capacity(control, payload, self.budget.limits().transmission_bytes)
            .and_then(|(control, payload)| control.checked_add(payload));
        new_slot_bytes
            .filter(|&bytes| bytes != 0 && bytes <= self.budget.limits().transmission_bytes)
            .and_then(|bytes| {
                self.in_flight_bytes()
                    .checked_sub(old_slot_bytes)?
                    .checked_add(bytes)
            })
            .is_some_and(|bytes| bytes <= self.budget.limits().in_flight_bytes)
    }

    fn animation_frame_count(&self) -> usize {
        self.frames.values().map(Vec::len).sum()
    }

    fn placement_state_len(&self) -> usize {
        self.virtual_placements.len().saturating_add(self.rel.len())
    }

    fn animation_bytes(&self) -> usize {
        self.frames
            .values()
            .flat_map(|frames| frames.iter())
            .fold(0usize, |total, frame| {
                total.saturating_add(frame.img.byte_len())
            })
    }

    fn animation_frame_fits(&self, bytes: usize) -> bool {
        self.animation_bytes()
            .checked_add(bytes)
            .is_some_and(|n| n <= self.budget.limits().animation_bytes)
    }

    /// Test-only accessor for the in-flight slot cap drift guard
    /// (`kitty_in_flight_slot_cap_refuses_new_ids_past_saturation`).
    #[cfg(test)]
    fn in_flight_len_for_test(&self) -> usize {
        self.in_flight.len()
    }

    /// Test-only accessor for the store slot cap drift guard
    /// (`kitty_stored_images_cap_holds_against_distinct_id_flood`).
    #[cfg(test)]
    fn store_len_for_test(&self) -> usize {
        self.store.len()
    }

    /// Test-only accessor for the anim slot cap drift guard
    /// (`kitty_anim_slot_cap_holds_against_distinct_id_flood`).
    /// Missing roots must not acquire playback state.
    #[cfg(test)]
    fn anim_len_for_test(&self) -> usize {
        self.anim.len()
    }

    fn compose_frame(&mut self, id: u32, values: &HashMap<String, String>) -> CommandResult {
        let intent = ReplyIntent::from_control(values, id);
        if !self.store.contains_key(&id) {
            return CommandResult::refused(intent, CommandStatus::MissingImage);
        }
        let dim = |key: &str| values.get(key).and_then(|value| value.parse::<u32>().ok());
        let source = dim("r").unwrap_or(0);
        let destination = dim("c").unwrap_or(0);
        let Some(src) = self.frame_image(id, source) else {
            return CommandResult::refused(intent, CommandStatus::MissingFrame);
        };
        let Some(dst) = self.frame_image(id, destination) else {
            return CommandResult::refused(intent, CommandStatus::MissingFrame);
        };
        let width = dim("w").filter(|&n| n != 0).unwrap_or(src.width);
        let height = dim("h").filter(|&n| n != 0).unwrap_or(src.height);
        let (sx, sy) = (dim("X").unwrap_or(0), dim("Y").unwrap_or(0));
        let (dx, dy) = (dim("x").unwrap_or(0), dim("y").unwrap_or(0));
        let fits = |image: &ImageData, x: u32, y: u32| {
            x.checked_add(width).is_some_and(|end| end <= image.width)
                && y.checked_add(height).is_some_and(|end| end <= image.height)
        };
        let overlaps = source == destination
            && u64::from(sx) < u64::from(dx) + u64::from(width)
            && u64::from(dx) < u64::from(sx) + u64::from(width)
            && u64::from(sy) < u64::from(dy) + u64::from(height)
            && u64::from(dy) < u64::from(sy) + u64::from(height);
        if !fits(&src, sx, sy) || !fits(&dst, dx, dy) || overlaps {
            return CommandResult::refused(intent, CommandStatus::InvalidFrameGeometry);
        }
        drop(dst);
        let patch = src.crop_transient(sx, sy, width, height);
        drop(src);
        let Some(patch) = patch else {
            return CommandResult::refused(intent, CommandStatus::NoSpace);
        };
        let replace = values.get("C").is_some_and(|value| value == "1");
        let Some(destination) = self.frame_image_mut(id, destination) else {
            return CommandResult::refused(intent, CommandStatus::MissingFrame);
        };
        if !destination.compose(&patch, dx, dy, replace) {
            return CommandResult::refused(intent, CommandStatus::NoSpace);
        }
        CommandResult::animated(intent, id, None)
    }

    fn transmit_frame(
        &mut self,
        id: u32,
        control: &str,
        payload: &str,
        values: &HashMap<String, String>,
    ) -> CommandResult {
        let id = self
            .frame_in_flight
            .as_ref()
            .map_or(id, |(first_id, _)| *first_id);
        let mut intent = self
            .frame_in_flight
            .as_ref()
            .and_then(|(_, acc)| acc.reply)
            .unwrap_or_else(|| ReplyIntent::from_control(values, id));
        intent.update_quiet(values);
        if !self.store.contains_key(&id) {
            self.frame_in_flight = None;
            return CommandResult::refused(intent, CommandStatus::MissingImage);
        }
        if self.frame_in_flight.is_none()
            && self.budget.in_flight_usage().0 >= self.budget.limits().in_flight_slots
        {
            return CommandResult::refused(intent, CommandStatus::NoSpace);
        }
        let payload = payload.trim();
        if !self.in_flight_append_fits(
            self.frame_in_flight.as_ref().map(|(_, acc)| acc),
            control,
            payload,
        ) {
            self.frame_in_flight = None;
            return CommandResult::refused(intent, CommandStatus::NoSpace);
        }
        let accepted = {
            let budget = self.budget.clone();
            let (_, acc) = self
                .frame_in_flight
                .get_or_insert_with(|| (id, Acc::default()));
            acc.reply = Some(intent);
            acc.append(control, payload, &budget)
        };
        if !accepted || self.in_flight_bytes() > self.budget.limits().in_flight_bytes {
            self.frame_in_flight = None;
            return CommandResult::refused(intent, CommandStatus::NoSpace);
        }
        if values.get("m").is_some_and(|value| value == "1") {
            return CommandResult::partial();
        }
        let Some((id, acc)) = self.frame_in_flight.take() else {
            return CommandResult::refused(intent, CommandStatus::InvalidImage);
        };
        let first = parse_control(&acc.control);
        if first.get("t").is_some_and(|medium| medium != "d") {
            return CommandResult::refused(intent, CommandStatus::UnsupportedMedium);
        }
        let staging = self.budget.query_scope();
        let patch = match decode_acc_with_budget(acc, &staging) {
            Ok(patch) => patch,
            Err(error) => return CommandResult::refused(intent, decode_status(error)),
        };
        let dim = |key: &str| first.get(key).and_then(|value| value.parse::<u32>().ok());
        let gap = first
            .get("z")
            .and_then(|value| value.parse::<i32>().ok())
            .filter(|&gap| gap != 0);
        let (x, y) = (dim("x").unwrap_or(0), dim("y").unwrap_or(0));
        let replace = first.get("X").is_some_and(|value| value == "1");
        let Some(root) = self.store.get(&id) else {
            return CommandResult::refused(intent, CommandStatus::MissingImage);
        };
        let (width, height, frame_bytes) = (root.width, root.height, root.byte_len());
        if !x.checked_add(patch.width).is_some_and(|end| end <= width)
            || !y.checked_add(patch.height).is_some_and(|end| end <= height)
        {
            return CommandResult::refused(intent, CommandStatus::InvalidFrameGeometry);
        }
        let last = self
            .frames
            .get(&id)
            .map_or(1, |frames| frames.len() as u32 + 1);
        // An `r` past the last frame appends, as kitty's
        // `handle_animation_frame_load_command` does, and the reply names the
        // frame actually written.
        let edit = dim("r").filter(|&frame| frame != 0 && frame <= last);
        if let Some(frame) = edit {
            let Some(target) = self.frame_image_mut(id, frame) else {
                return CommandResult::refused(intent, CommandStatus::MissingFrame);
            };
            if !target.compose(&patch, x, y, replace) {
                return CommandResult::refused(intent, CommandStatus::NoSpace);
            }
            if let Some(gap) = gap {
                if frame == 1 {
                    self.anim.entry(id).or_default().root_gap = gap;
                } else if let Some(frame) = self
                    .frames
                    .get_mut(&id)
                    .and_then(|frames| frames.get_mut(frame as usize - 2))
                {
                    frame.gap_ms = gap;
                }
            }
            return CommandResult::animated(intent, id, Some(frame));
        }
        // A missing background frame is a bad command however much room is
        // left, so it is refused as such before the room is checked.
        let background = dim("c").filter(|&frame| frame != 0);
        if background.is_some_and(|frame| self.frame_image(id, frame).is_none()) {
            return CommandResult::refused(intent, CommandStatus::InvalidFrameGeometry);
        }
        // A new frame is always root-sized. Refuse one that cannot be stored
        // before building a root-sized canvas for it, a full fill or copy.
        if !self.animation_frame_fits(frame_bytes)
            || self.animation_frame_count() >= self.budget.limits().animation_frames
            || (!self.frames.contains_key(&id)
                && self.frames.len() >= self.budget.limits().placements)
        {
            return CommandResult::refused(intent, CommandStatus::NoSpace);
        }
        let color = dim("Y");
        let mut frame = if x == 0
            && y == 0
            && patch.width == width
            && patch.height == height
            && background.is_none()
            && color.is_none()
        {
            patch
        } else {
            let canvas = if let Some(background) = background {
                let Some(source) = self.frame_image(id, background) else {
                    return CommandResult::refused(intent, CommandStatus::InvalidFrameGeometry);
                };
                source.copy_with_budget(&staging)
            } else {
                let color = color.unwrap_or(0);
                ImageData::solid_with_budget(
                    width,
                    height,
                    [
                        (color >> 24) as u8,
                        (color >> 16) as u8,
                        (color >> 8) as u8,
                        color as u8,
                    ],
                    &staging,
                )
            };
            let Some(mut canvas) = canvas else {
                return CommandResult::refused(intent, CommandStatus::NoSpace);
            };
            if !canvas.compose(&patch, x, y, replace) {
                return CommandResult::refused(intent, CommandStatus::NoSpace);
            }
            canvas
        };
        debug_assert_eq!(frame.byte_len(), frame_bytes);
        if let Some(frames) = self.frames.get_mut(&id) {
            if frames.try_reserve(1).is_err() || !frame.try_move_to_scope(&self.budget) {
                return CommandResult::refused(intent, CommandStatus::NoSpace);
            }
            frames.push(Frame {
                img: frame,
                gap_ms: gap.unwrap_or(40),
            });
        } else {
            let mut frames = Vec::new();
            if frames.try_reserve(1).is_err()
                || self.frames.try_reserve(1).is_err()
                || !frame.try_move_to_scope(&self.budget)
            {
                return CommandResult::refused(intent, CommandStatus::NoSpace);
            }
            frames.push(Frame {
                img: frame,
                gap_ms: gap.unwrap_or(40),
            });
            self.frames.insert(id, frames);
        }
        CommandResult::animated(intent, id, Some(last + 1))
    }

    fn frame_image_mut(&mut self, id: u32, number: u32) -> Option<&mut ImageData> {
        match number {
            0 => None,
            1 => self.store.get_mut(&id),
            _ => self
                .frames
                .get_mut(&id)
                .and_then(|frames| frames.get_mut(number as usize - 2))
                .map(|frame| &mut frame.img),
        }
    }

    /// A clone of a 1-based frame's pixels: `n == 1` is the root/base image,
    /// `n >= 2` is `frames[n-2]` (used as a composition background).
    fn frame_image(&self, id: u32, n: u32) -> Option<ImageData> {
        if n == 0 {
            return None;
        }
        if n == 1 {
            self.store.get(&id).cloned()
        } else {
            self.frames
                .get(&id)
                .and_then(|f| f.get(n as usize - 2))
                .map(|fr| fr.img.clone())
        }
    }
}

fn parse_control(s: &str) -> HashMap<String, String> {
    s.split(',')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect()
}

fn placement_params(kv: &HashMap<String, String>) -> PlacementParams {
    let u32_value = |key: &str| kv.get(key).and_then(|value| value.parse::<u32>().ok());
    PlacementParams {
        source_x: u32_value("x").unwrap_or(0),
        source_y: u32_value("y").unwrap_or(0),
        source_width: u32_value("w").unwrap_or(0),
        source_height: u32_value("h").unwrap_or(0),
        columns: u32_value("c").unwrap_or(0),
        rows: u32_value("r").unwrap_or(0),
        cell_x_offset: u32_value("X").unwrap_or(0),
        cell_y_offset: u32_value("Y").unwrap_or(0),
        suppress_cursor_movement: u32_value("C") == Some(1),
    }
}

/// Inflate a zlib (`o=z`) kitty payload, never allocating more than `cap`
/// bytes. A decompression bomb — a tiny compressed stream that inflates to
/// gigabytes — returns `InvalidImage` instead of OOMing/aborting the process.
/// Reservation and allocation failures return `NoSpace`.
/// The read loop stops at `cap`; one more byte after that proves the stream
/// is over budget, so we reject it rather than silently truncate.
fn inflate_bounded_with_budget(
    compressed: &[u8],
    cap: usize,
    budget: &GraphicsBudget,
) -> Result<(Vec<u8>, GraphicsReservation), DecodeError> {
    if cap == 0 || cap > budget.limits().image_bytes {
        return Err(DecodeError::InvalidImage);
    }
    let mut reservation = budget
        .reserve_transient_cpu(cap)
        .ok_or(DecodeError::NoSpace)?;
    let mut decoder = flate2::read::ZlibDecoder::new(compressed);
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    while out.len() < cap {
        let remaining = cap - out.len();
        let chunk_len = remaining.min(chunk.len());
        let n = decoder
            .read(&mut chunk[..chunk_len])
            .map_err(|_| DecodeError::InvalidImage)?;
        if n == 0 {
            break;
        }
        let needed = out.len().checked_add(n).ok_or(DecodeError::NoSpace)?;
        if needed > out.capacity() {
            // The cap lease covers the new allocation. A moving reallocation
            // also holds the old capacity until the allocator releases it.
            let _moving = if out.capacity() > 0 {
                Some(
                    budget
                        .reserve_transient_cpu(out.capacity())
                        .ok_or(DecodeError::NoSpace)?,
                )
            } else {
                None
            };
            let capacity = needed.max(out.capacity().saturating_mul(2)).min(cap);
            out.try_reserve_exact(capacity - out.len())
                .map_err(|_| DecodeError::NoSpace)?;
        }
        out.extend_from_slice(&chunk[..n]);
    }
    let mut extra = [0u8; 1];
    if decoder
        .read(&mut extra)
        .map_err(|_| DecodeError::InvalidImage)?
        != 0
        || out.is_empty()
    {
        return Err(DecodeError::InvalidImage);
    }
    if !reservation.shrink_to(out.capacity()) {
        return Err(DecodeError::NoSpace);
    }
    Ok((out, reservation))
}

#[cfg(test)]
fn inflate_bounded(compressed: &[u8], cap: u64) -> Option<Vec<u8>> {
    let cap = usize::try_from(cap).ok()?;
    inflate_bounded_with_budget(compressed, cap, &GraphicsBudget::default())
        .ok()
        .map(|(v, _)| v)
}

#[cfg(test)]
fn decode(control: &str, b64: &str) -> Option<ImageData> {
    decode_with_budget(control, b64, &GraphicsBudget::default())
}

#[cfg(test)]
fn decode_with_budget(control: &str, b64: &str, budget: &GraphicsBudget) -> Option<ImageData> {
    if b64.len() > budget.limits().transmission_bytes {
        return None;
    }
    let (raw, reservation) = crate::decode_base64::decode(b64, budget).ok()?;
    decode_raw_with_budget(parse_control(control), raw, reservation, budget).ok()
}

fn decode_status(error: DecodeError) -> CommandStatus {
    match error {
        DecodeError::InvalidImage => CommandStatus::InvalidImage,
        DecodeError::NoSpace => CommandStatus::NoSpace,
    }
}

fn decode_acc_with_budget(acc: Acc, budget: &GraphicsBudget) -> Result<ImageData, DecodeError> {
    let kv = parse_control(&acc.control);
    let (raw, reservation) = crate::decode_base64::decode_bytes(acc.payload.bytes(), budget)?;
    // The accumulator owns both payload capacity and its lease. Neither survives
    // into inflation or pixel decoding, including queries and animation frames.
    drop(acc);
    decode_raw_with_budget(kv, raw, reservation, budget)
}

fn decode_raw_with_budget(
    kv: HashMap<String, String>,
    raw: Vec<u8>,
    raw_reservation: GraphicsReservation,
    budget: &GraphicsBudget,
) -> Result<ImageData, DecodeError> {
    let (raw, _raw_reservation) = if kv.get("o").is_some_and(|s| s == "z") {
        let (inflated, reservation) =
            inflate_bounded_with_budget(&raw, budget.limits().image_bytes, budget)?;
        drop(raw);
        drop(raw_reservation);
        if inflated.capacity() == inflated.len() {
            (inflated, reservation)
        } else {
            // Compact only after releasing compressed input. The old capacity
            // stays charged during the copy, including for raw RGBA ownership.
            let tight_reservation = budget
                .reserve_transient_cpu(inflated.len())
                .ok_or(DecodeError::NoSpace)?;
            let mut tight = Vec::new();
            tight
                .try_reserve_exact(inflated.len())
                .map_err(|_| DecodeError::NoSpace)?;
            tight.extend_from_slice(&inflated);
            drop(inflated);
            drop(reservation);
            (tight, tight_reservation)
        }
    } else {
        (raw, raw_reservation)
    };
    match kv.get("f").map(|s| s.as_str()).unwrap_or("32") {
        "100" => ImageData::decode_encoded_with_budget(&raw, budget),
        "32" => {
            let w: u32 = kv
                .get("s")
                .and_then(|value| value.parse().ok())
                .ok_or(DecodeError::InvalidImage)?;
            let h: u32 = kv
                .get("v")
                .and_then(|value| value.parse().ok())
                .ok_or(DecodeError::InvalidImage)?;
            let bytes = rgba_bytes(w, h).ok_or(DecodeError::InvalidImage)?;
            if raw.len() != bytes {
                return Err(DecodeError::InvalidImage);
            }
            let reservation = budget
                .reserve_image_cpu(bytes)
                .ok_or(DecodeError::NoSpace)?;
            ImageData::from_reserved(w, h, raw, reservation).ok_or(DecodeError::InvalidImage)
        }
        "24" => {
            let w: u32 = kv
                .get("s")
                .and_then(|value| value.parse().ok())
                .ok_or(DecodeError::InvalidImage)?;
            let h: u32 = kv
                .get("v")
                .and_then(|value| value.parse().ok())
                .ok_or(DecodeError::InvalidImage)?;
            // Validate the payload length against the declared dimensions
            // BEFORE the 4/3 RGBA expansion, as the f=32 arm does. Otherwise a
            // mismatched 1x1 claim carrying a huge payload from an untrusted
            // PTY costs a payload-sized alloc and copy first.
            let pixels = u64::from(w)
                .checked_mul(u64::from(h))
                .ok_or(DecodeError::InvalidImage)?;
            let expected = usize::try_from(pixels.checked_mul(3).ok_or(DecodeError::InvalidImage)?)
                .map_err(|_| DecodeError::InvalidImage)?;
            if raw.len() != expected {
                return Err(DecodeError::InvalidImage);
            }
            let rgba_len = rgba_bytes(w, h).ok_or(DecodeError::InvalidImage)?;
            let reservation = budget
                .reserve_image_cpu(rgba_len)
                .ok_or(DecodeError::NoSpace)?;
            let mut rgba = Vec::new();
            rgba.try_reserve_exact(rgba_len)
                .map_err(|_| DecodeError::NoSpace)?;
            for px in raw.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            ImageData::from_reserved(w, h, rgba, reservation).ok_or(DecodeError::InvalidImage)
        }
        _ => Err(DecodeError::InvalidImage),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query_reply(out: KittyOut) -> Option<String> {
        match out {
            KittyOut::Query(reply) => Some(reply.encode()),
            KittyOut::None => None,
            _ => panic!("query must not place, delete, or animate an image"),
        }
    }

    // A maximum transmission and maximum RGBA output, through all decode stages.
    // PNG and zlib permit trailing bytes; padding exercises the wire/inflate caps
    // without a large incompressible fixture checked into the repository.
    fn maximum_transmission_fixture(budget: &GraphicsBudget) -> (&'static str, String) {
        use image::ImageEncoder;
        use std::io::Write;
        let limits = budget.limits();
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(
                &vec![0; limits.image_bytes],
                4096,
                4096,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        png.resize(limits.image_bytes, 0);
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(&png).unwrap();
        drop(png);
        let mut compressed = encoder.finish().unwrap();
        let control = "a=t,i=1,f=100,o=z,m=1";
        let clean_len = (limits.transmission_bytes - control.len() - 1) / 4 * 4;
        compressed.resize(clean_len / 4 * 3, 0);
        let mut payload = base64::engine::general_purpose::STANDARD.encode(&compressed);
        drop(compressed);
        payload.insert(4, ' ');
        payload.extend(std::iter::repeat_n(
            ' ',
            limits.transmission_bytes - control.len() - payload.len(),
        ));
        (control, payload)
    }

    fn maximum_transmission(budget: &GraphicsBudget) -> KittyState {
        let limits = budget.limits();
        let (control, payload) = maximum_transmission_fixture(budget);
        let mut state = KittyState::new(budget.clone());
        for (index, chunk) in payload.as_bytes().chunks(1024 * 1024).enumerate() {
            let control = if index == 0 { control } else { "m=1" };
            let body = format!("{control};{}", std::str::from_utf8(chunk).unwrap());
            state.feed(&body);
        }
        drop(payload);
        assert_eq!(state.in_flight_bytes(), limits.transmission_bytes);
        state.feed("m=0;");
        state
    }

    fn maximum_transmission_with_extractor_chunks(pattern: &[usize], name: &str) -> usize {
        maximum_transmission_with_extractor_replay(pattern, name, false)
    }

    fn maximum_transmission_with_extractor_replay(
        pattern: &[usize],
        name: &str,
        synchronized: bool,
    ) -> usize {
        let budget = GraphicsBudget::isolated(crate::GraphicsLimits::default()).unwrap();
        let (control, payload) = maximum_transmission_fixture(&budget);
        let mut extractor = crate::Extractor::with_budget(budget.clone());
        let mut offset = 0;
        let mut index = 0;
        let mut wire = String::new();
        let mut deferred = Vec::new();
        extractor.set_graphics_deferred(synchronized);
        while offset < payload.len() {
            let size = pattern[index.min(pattern.len() - 1)].min(payload.len() - offset);
            let more = offset + size < payload.len();
            let control = if offset == 0 {
                control
            } else if more {
                "m=1"
            } else {
                "m=0"
            };
            wire.clear();
            wire.push_str("\x1b_G");
            wire.push_str(control);
            wire.push(';');
            wire.push_str(&payload[offset..offset + size]);
            wire.push_str("\x1b\\");
            assert!(wire.len() - 4 <= budget.limits().sequence_bytes);
            for chunk in extractor.feed(wire.as_bytes()) {
                if let crate::Chunk::DeferredGraphics(graphics) = chunk {
                    deferred.push(graphics);
                }
            }
            offset += size;
            index += 1;
            assert_eq!(
                budget.in_flight_usage().0,
                usize::from(more && !synchronized),
                "upload discarded after {offset} payload bytes ({name})"
            );
        }
        drop(payload);
        extractor.set_graphics_deferred(false);
        assert_eq!(deferred.len(), if synchronized { index } else { 0 });
        let count = deferred.len();
        for (index, graphics) in deferred.into_iter().enumerate() {
            extractor.replay_graphics_with(graphics, |_, _| {});
            assert_eq!(budget.in_flight_usage().0, usize::from(index + 1 < count));
        }
        let out = extractor.feed(b"\x1b_Ga=p,i=1;\x1b\\");
        let image = out
            .iter()
            .find_map(|chunk| match chunk {
                crate::Chunk::Image(placed) => Some(&placed.img),
                _ => None,
            })
            .expect("maximum transmission must survive extractor chunks");
        assert_eq!(
            (image.width, image.height, image.rgba.len()),
            (4096, 4096, 64 * 1024 * 1024)
        );
        let (current, peak) = budget.transient_usage();
        eprintln!("{name} extractor transient peak: {peak} bytes");
        assert_eq!(current, 0);
        assert!(peak <= 184 * 1024 * 1024, "transient peak: {peak}");
        drop((out, extractor));
        assert_eq!(budget.usage(), (0, 0, 0, 0));
        assert_eq!(budget.in_flight_usage(), (0, 0));
        peak
    }

    #[test]
    fn maximum_transmission_transient_peak_with_uneven_extractor_chunks() {
        let mib = 1024 * 1024;
        assert_eq!(
            maximum_transmission_with_extractor_chunks(
                &[
                    11 * mib,
                    11 * mib,
                    11 * mib,
                    11 * mib,
                    11 * mib,
                    11 * mib,
                    11 * mib,
                    15 * mib
                ],
                "uneven",
            ),
            180_355_038
        );
    }

    #[test]
    fn maximum_transmission_transient_peak_with_one_byte_extractor_chunks() {
        assert_eq!(
            maximum_transmission_with_extractor_chunks(&[1], "1-byte"),
            176_160_750
        );
    }

    #[test]
    fn maximum_transmission_transient_peak_with_4k_extractor_chunks() {
        assert_eq!(
            maximum_transmission_with_extractor_chunks(&[4096], "4-KiB"),
            176_160_750
        );
    }

    #[test]
    fn maximum_transmission_transient_peak_with_maximum_extractor_chunks() {
        let limits = crate::GraphicsLimits::default();
        let maximum = limits.sequence_bytes - "Gm=0;".len();
        let payload_len = limits.transmission_bytes - "a=t,i=1,f=100,o=z,m=1".len();
        // Put a full sequence in the final append, where payload, base64 output
        // and the extractor's sequence lease all overlap.
        assert_eq!(
            maximum_transmission_with_extractor_chunks(
                &[payload_len % maximum, maximum],
                "maximum-size",
            ),
            192_937_966
        );
    }

    #[test]
    fn maximum_transmission_transient_peak_with_synchronized_replay() {
        let limits = crate::GraphicsLimits::default();
        let maximum = limits.sequence_bytes - "Gm=0;".len();
        let payload_len = limits.transmission_bytes - "a=t,i=1,f=100,o=z,m=1".len();
        assert_eq!(
            maximum_transmission_with_extractor_replay(
                &[payload_len % maximum, maximum],
                "synchronized maximum-size",
                true,
            ),
            192_937_970
        );
    }

    #[test]
    fn maximum_transmission_transient_peak_and_idle_terminal_decode() {
        let budget = GraphicsBudget::isolated(crate::GraphicsLimits::default()).unwrap();
        let state = maximum_transmission(&budget);
        let (current, peak) = budget.transient_usage();
        eprintln!(
            "maximum transmission transient peak: {peak} bytes ({:.6} MiB)",
            peak as f64 / 1048576.0
        );
        let image = state
            .image(1)
            .expect("maximum legitimate image decodes on an idle terminal");
        assert_eq!(
            (image.width, image.height, image.rgba.len()),
            (4096, 4096, 64 * 1024 * 1024)
        );
        assert_eq!(current, 0);
        assert_eq!(peak, 176_160_750);
        assert!(peak <= 168 * 1024 * 1024, "staged transient peak: {peak}");
        assert!(peak < 390 * 1024 * 1024 / 2);
        drop(state);
        assert_eq!(budget.usage(), (0, 0, 0, 0));
    }

    #[test]
    fn terminal_transient_ceiling_refuses_decode_without_blocking_another_terminal() {
        let first = GraphicsBudget::isolated(crate::GraphicsLimits::default()).unwrap();
        let second = first.terminal_scope();
        let held = first
            .reserve_transient_cpu(first.limits().transient_cpu_bytes)
            .unwrap();
        let mut state = KittyState::new(first.clone());
        let result = state.feed_command(Command::parse("a=t,i=1,f=32,s=1,v=1;AQIDBA==").unwrap());
        assert!(matches!(
            result.completion,
            CommandCompletion::Finished(Some(CommandReply {
                status: CommandStatus::NoSpace,
                ..
            }))
        ));
        assert_eq!(
            query_reply(state.feed("a=q,i=2,f=32,s=1,v=1;AQIDBA==")),
            Some("\x1b_Gi=2;EINVAL:Invalid image data\x1b\\".into())
        );
        let mut other = KittyState::new(second);
        other.feed("a=t,i=3,f=32,s=1,v=1;AQIDBA==");
        assert!(other.image(3).is_some());
        assert_eq!(first.transient_usage().0, held.bytes());
        drop((held, state, other));
        assert_eq!(first.usage(), (0, 0, 0, 0));
    }

    #[test]
    fn base64_upload_pressure_reports_no_space() {
        assert_upload_pressure_reports_no_space(false, 0);
    }

    #[test]
    fn zlib_upload_reservation_pressure_reports_no_space() {
        // Base64 fits, but the initial 16 KiB inflation lease does not.
        assert_upload_pressure_reports_no_space(true, 8192);
    }

    #[test]
    fn zlib_upload_growth_pressure_reports_no_space() {
        // The inflation lease fits, but holding the old 8 KiB allocation does not.
        assert_upload_pressure_reports_no_space(true, 20480);
    }

    fn assert_upload_pressure_reports_no_space(compressed: bool, headroom: usize) {
        use std::io::Write;
        let pixels = vec![7; 16384];
        let raw = base64::engine::general_purpose::STANDARD.encode(&pixels);
        let payload = if compressed {
            let mut encoder =
                flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            encoder.write_all(&pixels).unwrap();
            base64::engine::general_purpose::STANDARD.encode(encoder.finish().unwrap())
        } else {
            raw.clone()
        };
        for action in ["t", "f"] {
            for process_pressure in [false, true] {
                let budget = GraphicsBudget::isolated(crate::GraphicsLimits {
                    image_bytes: 16384,
                    retained_bytes: 32768,
                    transient_cpu_bytes: 49152,
                    process_cpu_bytes: if process_pressure { 65536 } else { 131072 },
                    ..crate::GraphicsLimits::default()
                })
                .unwrap();
                let mut state = KittyState::new(budget.clone());
                state.feed(&format!("a=t,i=1,f=32,s=128,v=32;{raw}"));
                assert_eq!(state.image(1).unwrap().rgba.as_slice(), pixels);
                let control = format!(
                    "a={action},i={},f=32,s=128,v=32{}",
                    if action == "t" { 2 } else { 1 },
                    if compressed { ",o=z" } else { "" },
                );
                let result = state
                    .feed_command(Command::parse(&format!("{control},m=1;{payload}")).unwrap());
                assert!(matches!(result.completion, CommandCompletion::Partial));
                let pressure_scope = if process_pressure {
                    budget.terminal_scope()
                } else {
                    budget.clone()
                };
                let available = if process_pressure {
                    budget.limits().process_cpu_bytes - budget.usage().0
                } else {
                    budget.limits().transient_cpu_bytes - budget.transient_usage().0
                };
                let held = pressure_scope
                    .reserve_transient_cpu(available - headroom)
                    .unwrap();
                let finish = format!("a={action},i={},m=0;", if action == "t" { 2 } else { 1 });
                let result = state.feed_command(Command::parse(&finish).unwrap());
                let CommandCompletion::Finished(Some(reply)) = result.completion else {
                    panic!("upload must finish with a reply");
                };
                assert_eq!(
                    reply.status,
                    CommandStatus::NoSpace,
                    "{control}: process pressure={process_pressure}, headroom={headroom}",
                );
                assert!(state.image(2).is_none());
                assert!(state.frames(1).is_empty());
                assert_eq!(state.image(1).unwrap().rgba.as_slice(), pixels);
                assert_eq!(budget.in_flight_usage(), (0, 0));
                drop(held);
                assert_eq!(budget.transient_usage().0, 0);
                assert_eq!(budget.usage(), (16384, 16384, 0, 0));
                state.feed(&format!("{control};{payload}"));
                let image = if action == "t" {
                    state.image(2).unwrap()
                } else {
                    &state.frames(1)[0].img
                };
                assert_eq!(image.rgba.as_slice(), pixels);
                drop(state);
                assert_eq!(budget.usage(), (0, 0, 0, 0));
            }
        }
    }

    #[test]
    fn malformed_uploads_report_invalid_image() {
        use std::io::Write;
        let compress = |bytes: &[u8]| {
            let mut encoder =
                flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            encoder.write_all(bytes).unwrap();
            base64::engine::general_purpose::STANDARD.encode(encoder.finish().unwrap())
        };
        let oversized = compress(&[0; 2048]);
        let empty = compress(&[]);
        for action in ["t", "f"] {
            let budget = GraphicsBudget::isolated(crate::GraphicsLimits {
                image_bytes: 1024,
                ..crate::GraphicsLimits::default()
            })
            .unwrap();
            let mut state = KittyState::new(budget.clone());
            state.feed("a=t,i=1,f=32,s=1,v=1;AQIDBA==");
            for (compression, payload) in [
                ("", "AQIDBA=!"),
                (",o=z", "AQIDBA=="),
                (",o=z", oversized.as_str()),
                (",o=z", empty.as_str()),
            ] {
                let body = format!("a={action},i=1,f=32,s=1,v=1{compression};{payload}");
                let result = state.feed_command(Command::parse(&body).unwrap());
                assert!(matches!(
                    result.completion,
                    CommandCompletion::Finished(Some(CommandReply {
                        status: CommandStatus::InvalidImage,
                        ..
                    }))
                ));
                assert_eq!(state.image(1).unwrap().rgba.as_slice(), &[1, 2, 3, 4]);
                assert!(state.frames(1).is_empty());
                assert_eq!(budget.transient_usage().0, 0);
                assert_eq!(budget.in_flight_usage(), (0, 0));
            }
            drop(state);
            assert_eq!(budget.usage(), (0, 0, 0, 0));
        }
    }

    #[test]
    fn encoded_upload_scratch_exhaustion_reports_no_space() {
        use image::ImageEncoder;
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[5, 6, 7, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        let encoded = base64::engine::general_purpose::STANDARD.encode(png);
        for control in ["a=t,i=3,f=100", "a=f,i=1,f=100"] {
            let budget = GraphicsBudget::isolated(crate::GraphicsLimits {
                image_bytes: 1024,
                transient_cpu_bytes: 2048,
                ..crate::GraphicsLimits::default()
            })
            .unwrap();
            let mut state = KittyState::new(budget);
            state.feed("a=t,i=1,f=32,s=1,v=1;AQID/w==");
            state.feed(&format!("a=t,i=2,m=1;{}", "A".repeat(1024)));
            assert!(state.in_flight.contains_key(&2));
            let body = format!("{control};{encoded}");
            let result = state.feed_command(Command::parse(&body).unwrap());
            assert!(
                matches!(
                    result.completion,
                    CommandCompletion::Finished(Some(CommandReply {
                        status: CommandStatus::NoSpace,
                        ..
                    }))
                ),
                "decoder scratch exhaustion must report ENOSPC for {control}"
            );
            state.in_flight.remove(&2);
            state.feed(&body);
            if control.starts_with("a=t") {
                assert!(
                    state.image(3).is_some(),
                    "upload retries after pressure clears"
                );
            } else {
                assert_eq!(
                    state.frames(1).len(),
                    1,
                    "frame retries after pressure clears"
                );
            }
            let invalid = format!("{control};AAAA");
            let result = state.feed_command(Command::parse(&invalid).unwrap());
            assert!(matches!(
                result.completion,
                CommandCompletion::Finished(Some(CommandReply {
                    status: CommandStatus::InvalidImage,
                    ..
                }))
            ));
        }
    }

    #[test]
    fn transient_refused_decode_releases_partial_reservations() {
        let limits = crate::GraphicsLimits {
            transient_cpu_bytes: 64,
            ..crate::GraphicsLimits::default()
        };
        let budget = GraphicsBudget::isolated(limits).unwrap();
        let held = budget.reserve_transient_cpu(32).unwrap();
        let mut state = KittyState::new(budget.clone());
        // Accumulator fits, but its base64 output does not fit alongside it.
        state.feed("a=t,i=1,f=32,s=1,v=1;AQIDBA==");
        assert!(state.image(1).is_none());
        assert_eq!(budget.transient_usage().0, 32);
        assert_eq!(budget.usage(), (32, 0, 0, 0));
        assert_eq!(budget.in_flight_usage(), (0, 0));
        drop((held, state));
        assert_eq!(budget.transient_usage().0, 0);
        assert_eq!(budget.usage(), (0, 0, 0, 0));

        use image::ImageEncoder;
        use std::io::Write;
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[1, 2, 3, 4], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(&vec![0; 32768]).unwrap();
        for (control, bytes, image_cap, transient_cap) in [
            ("f=100", png, 1024, 1024), // Decoder scratch overlaps encoded bytes.
            (
                "f=32,s=8192,v=1,o=z",
                encoder.finish().unwrap(),
                32768,
                40000,
            ), // Moving inflate buffer.
        ] {
            let budget = GraphicsBudget::isolated(crate::GraphicsLimits {
                image_bytes: image_cap,
                transient_cpu_bytes: transient_cap,
                ..crate::GraphicsLimits::default()
            })
            .unwrap();
            let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
            assert!(decode_with_budget(control, &encoded, &budget).is_none());
            assert_eq!(budget.transient_usage().0, 0);
            assert_eq!(budget.usage(), (0, 0, 0, 0));
        }
    }

    #[test]
    fn segmented_payload_growth_refusal_releases_allocated_segments() {
        let control = "a=t,i=1,m=1";
        let budget = GraphicsBudget::isolated(crate::GraphicsLimits {
            transient_cpu_bytes: 2 * PAYLOAD_SEGMENT_BYTES + control.len(),
            ..crate::GraphicsLimits::default()
        })
        .unwrap();
        let mut state = KittyState::new(budget.clone());
        let body = format!("{control};{}", "A".repeat(3 * PAYLOAD_SEGMENT_BYTES));
        let result = state.feed_command(Command::parse(&body).unwrap());
        assert!(matches!(
            result.completion,
            CommandCompletion::Finished(Some(CommandReply {
                status: CommandStatus::NoSpace,
                ..
            }))
        ));
        assert_eq!(
            budget.transient_usage(),
            (0, 2 * PAYLOAD_SEGMENT_BYTES + control.len())
        );
        assert_eq!(budget.in_flight_usage(), (0, 0));
        assert_eq!(budget.usage(), (0, 0, 0, 0));
        state.feed("a=t,i=1,f=32,s=1,v=1;AQIDBA==");
        assert!(
            state.image(1).is_some(),
            "retry after segment growth refusal"
        );
        drop(state);
        assert_eq!(budget.usage(), (0, 0, 0, 0));
    }

    #[test]
    fn segmented_payload_decodes_quartets_across_allocations() {
        let budget = GraphicsBudget::isolated(crate::GraphicsLimits::default()).unwrap();
        let mut acc = Acc::default();
        for chunk in ["A", "QI", "DBA=="] {
            assert!(acc.append("f=32,s=1,v=1", chunk, &budget));
        }
        assert_eq!(
            acc.payload
                .segments
                .iter()
                .map(|segment| segment.len())
                .collect::<Vec<_>>(),
            [1, 2, 5]
        );
        let image = decode_acc_with_budget(acc, &budget).expect("quartets spanning segments");
        assert_eq!(image.rgba.as_slice(), &[1, 2, 3, 4]);
        assert_eq!(budget.transient_usage().0, 0);
        drop(image);
        assert_eq!(budget.usage(), (0, 0, 0, 0));
    }

    #[test]
    fn chunked_upload_segments_never_move_and_are_charged() {
        let budget = GraphicsBudget::isolated(crate::GraphicsLimits::default()).unwrap();
        let mut acc = Acc::default();
        let chunk = "AQID".repeat(1024);
        let mut pointers = Vec::new();
        for _ in 0..256 {
            assert!(acc.append("a=t,f=32,s=512,v=512", &chunk, &budget));
            for (segment, &pointer) in acc.payload.segments.iter().zip(&pointers) {
                assert_eq!(segment.as_ptr(), pointer, "payload segment moved");
            }
            pointers = acc
                .payload
                .segments
                .iter()
                .map(|segment| segment.as_ptr())
                .collect();
            assert!(
                acc.payload
                    .segments
                    .iter()
                    .all(|segment| segment.len() <= PAYLOAD_SEGMENT_BYTES)
            );
            let allocated = acc.control.capacity() + acc.payload.capacity;
            assert_eq!(
                budget.usage().0,
                allocated,
                "allocated upload capacity must be charged"
            );
            assert_eq!(
                budget.in_flight_usage().1,
                allocated,
                "in-flight capacity must be charged"
            );
        }
        assert_eq!(
            acc.payload.bytes().collect::<Vec<_>>(),
            chunk.repeat(256).as_bytes()
        );
        assert!(
            acc.payload.segments.len() <= 12,
            "256 continuation chunks must use bounded segment metadata"
        );
        drop(acc);
        assert_eq!(budget.usage(), (0, 0, 0, 0));
        assert_eq!(budget.in_flight_usage(), (0, 0));
    }

    #[test]
    fn query_decodes_without_replacing_stored_pixels_or_partial_uploads() {
        let mut state = KittyState::default();
        state.feed("a=T,i=31,U=1,p=2,f=32,s=1,v=1;AQIDBA==");
        state.feed("a=f,i=31,f=32,s=1,v=1;AQIDBA==");
        state.feed("a=t,i=99,m=1,f=32,s=1,v=1;AQID");
        let original = state.image(31).unwrap().rgba.clone();
        assert_eq!(
            query_reply(state.feed("a=q,i=31,f=24,s=1,v=1;AAAA")),
            Some("\x1b_Gi=31;OK\x1b\\".into())
        );
        assert!(std::sync::Arc::ptr_eq(
            &original,
            &state.image(31).unwrap().rgba
        ));
        assert!(state.virtual_placement(31, 2).is_some());
        assert_eq!(state.frames(31).len(), 1);
        state.feed("i=99,m=0;BA==");
        assert_eq!(&**state.image(99).unwrap().rgba, &[1, 2, 3, 4]);
        assert_eq!(state.store.len(), 2);
    }

    #[test]
    fn query_reports_invalid_data_and_unsupported_media_and_honors_quiet() {
        for (payload, quiet, expected) in [
            ("AAAA", "", Some("OK")),
            ("AAAA", ",q=1", None),
            ("AAAA", ",q=2", None),
            ("AQIDBA==", "", Some("EINVAL:Invalid image data")),
            ("AQIDBA==", ",q=1", Some("EINVAL:Invalid image data")),
            ("AQIDBA==", ",q=2", None),
            ("%%%%", "", Some("EINVAL:Invalid image data")),
        ] {
            let mut state = KittyState::default();
            let reply =
                query_reply(state.feed(&format!("a=q,i=4294967295,f=24,s=1,v=1{quiet};{payload}")));
            assert_eq!(
                reply,
                expected.map(|text| format!("\x1b_Gi=4294967295;{text}\x1b\\"))
            );
            assert!(state.store.is_empty());
        }
        let mut state = KittyState::default();
        assert_eq!(
            query_reply(state.feed("a=q,i=7,t=f,f=24,s=1,v=1;AAAA")),
            Some("\x1b_Gi=7;ENOTSUP:Unsupported transmission medium\x1b\\".into())
        );
        assert_eq!(
            query_reply(state.feed("a=q,i=7,I=2,f=24,s=1,v=1;AAAA")),
            Some("\x1b_Gi=7;EINVAL:Invalid image data\x1b\\".into())
        );
    }

    #[test]
    fn query_uses_temporary_pixels_when_the_retained_quota_is_full() {
        use image::ImageEncoder;
        use std::io::Write;
        let limits = crate::GraphicsLimits {
            image_bytes: 64 * 1024,
            retained_bytes: 64 * 1024,
            process_cpu_bytes: 512 * 1024,
            transient_cpu_bytes: 512 * 1024,
            ..crate::GraphicsLimits::default()
        };
        let budget = GraphicsBudget::isolated(limits).unwrap();
        let held = ImageData::new_with_budget(128, 128, vec![0; 64 * 1024], &budget).unwrap();
        let mut state = KittyState::new(budget.clone());
        let baseline = budget.usage();
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[1, 2, 3, 4], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        let mut compressed =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        compressed.write_all(&[1, 2, 3]).unwrap();
        let encoded_png = base64::engine::general_purpose::STANDARD.encode(png);
        let encoded_zlib =
            base64::engine::general_purpose::STANDARD.encode(compressed.finish().unwrap());
        for (control, payload) in [
            ("f=24,s=1,v=1", "AQID"),
            ("f=32,s=1,v=1", "AQIDBA=="),
            ("f=100", encoded_png.as_str()),
            ("f=24,s=1,v=1,o=z", encoded_zlib.as_str()),
        ] {
            assert_eq!(
                query_reply(state.feed(&format!("a=q,i=9,{control};{payload}"))),
                Some("\x1b_Gi=9;OK\x1b\\".into())
            );
            assert_eq!(budget.usage(), baseline);
        }
        drop(state);
        drop(held);
        assert_eq!(budget.usage(), (0, 0, 0, 0));
    }

    #[test]
    fn chunked_query_retains_id_and_quiet_until_final_chunk() {
        let mut state = KittyState::default();
        assert!(query_reply(state.feed("a=q,i=73,f=32,s=1,v=1,m=1;AQ")).is_none());
        assert!(query_reply(state.feed("m=1,q=1;ID")).is_none());
        assert!(query_reply(state.feed("m=0;BA==")).is_none());
        assert!(state.store.is_empty());
        assert!(query_reply(state.feed("a=q,i=74,f=32,s=1,v=1,m=1;AQID")).is_none());
        assert_eq!(
            query_reply(state.feed("m=0;BA==")),
            Some("\x1b_Gi=74;OK\x1b\\".into())
        );
        assert!(state.store.is_empty());
        assert!(state.query_in_flight.is_none());
    }

    // One opaque RGBA pixel (f=32,s=1,v=1): bytes [1,2,3,4].
    const PX: &str = "AQIDBA==";

    /// The f=24 RGB arm validates the payload length against
    /// the declared dimensions BEFORE the 4/3 RGBA expansion. A mismatched 1x1
    /// claim carrying a larger payload is rejected (None) instead of allocating
    /// and copying first; a correctly-sized payload still decodes.
    #[test]
    fn kitty_f24_validates_payload_length_before_alloc() {
        let budget = GraphicsBudget::isolated(crate::GraphicsLimits::default()).unwrap();
        for blocks in [0, 1, 2] {
            for tail in [
                "", "A", "AA", "AAA", "AAAA", "AA==", "AAA=", "AB==", "AAB=", "AA==AAAA", "%%%%",
                "é",
            ] {
                let clean = format!("{}{tail}", "AAAA".repeat(blocks * 1024));
                let wrapped = clean.replace('A', "A \r\n\t");
                let expected = base64::engine::general_purpose::STANDARD
                    .decode(&clean)
                    .ok();
                let actual = crate::decode_base64::decode(&wrapped, &budget)
                    .ok()
                    .map(|(bytes, _)| bytes);
                assert_eq!(actual, expected, "{blocks} blocks, tail {tail}");
                assert_eq!(budget.usage(), (0, 0, 0, 0));
            }
        }
        // 1x1 RGB needs exactly 3 bytes. PX decodes to 4 -> mismatch -> None.
        assert!(super::decode("f=24,s=1,v=1", PX).is_none());
        // Exactly 3 bytes (base64 "AQID" = [1,2,3]) -> decodes.
        assert!(super::decode("f=24,s=1,v=1", "AQID").is_some());
    }

    /// An APC `G` body with a multi-MB control prefix (no ';')
    /// is rejected fast (KittyOut::None) instead of expanding into a huge
    /// transient HashMap in parse_control.
    #[test]
    fn kitty_rejects_oversized_apc_control_prefix() {
        let mut k = KittyState::default();
        // ~8 KB control half, no ';' separator -> over the 4 KiB cap.
        let body = "a=T,".repeat(2000);
        assert!(body.len() > 4096);
        assert!(matches!(k.feed(&body), KittyOut::None));
    }

    /// Drift guard for the kitty `o=z` decompression-bomb defense. A few dozen
    /// bytes of zlib inflate to 64 KiB of zeros; under a generous cap it
    /// decodes, under a tiny cap it's rejected (None) WITHOUT allocating the
    /// full output. This pins the `cap` bound on the inflate read loop.
    #[test]
    fn inflate_bounded_rejects_a_decompression_bomb() {
        use flate2::Compression;
        use flate2::write::ZlibEncoder;
        use std::io::Write;
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
        enc.write_all(&vec![0u8; 64 * 1024]).unwrap();
        let compressed = enc.finish().unwrap();
        assert!(
            compressed.len() < 1024,
            "zero-run should compress tiny (got {})",
            compressed.len()
        );
        // Generous cap → inflates to the full 64 KiB.
        let ok = super::inflate_bounded(&compressed, 64 * 1024).expect("fits under cap");
        assert_eq!(ok.len(), 64 * 1024);
        // Tiny cap (1 KiB) → rejected without materializing the 64 KiB output.
        assert!(super::inflate_bounded(&compressed, 1024).is_none());

        let budget = GraphicsBudget::isolated(crate::GraphicsLimits::default()).unwrap();
        for bytes in [4, 10004, 32764] {
            let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
            encoder.write_all(&vec![7; bytes]).unwrap();
            let payload =
                base64::engine::general_purpose::STANDARD.encode(encoder.finish().unwrap());
            let image =
                decode_with_budget(&format!("f=32,s={},v=1,o=z", bytes / 4), &payload, &budget)
                    .unwrap();
            assert_eq!(image.rgba.len(), bytes);
            assert_eq!(
                image.rgba.capacity(),
                bytes,
                "inflated capacity transfers without unused storage"
            );
            assert_eq!(budget.transient_usage().0, 0);
            assert_eq!(budget.usage(), (bytes, bytes, 0, 0));
            drop(image);
            assert_eq!(budget.usage(), (0, 0, 0, 0));
        }
    }

    #[test]
    fn transmit_and_display_virtual_placement() {
        let mut k = KittyState::default();
        let out = k.feed(&format!("a=T,U=1,i=7,c=2,r=3,f=32,s=1,v=1;{PX}"));
        assert!(
            matches!(
                out,
                KittyOut::Virtual {
                    id: 7,
                    placement: 0
                }
            ),
            "a=T,U=1 must register a virtual placement, not draw at cursor"
        );
        assert!(
            k.image(7).is_some(),
            "image still stored for later compositing"
        );
        assert_eq!(
            k.virtual_placement(7, 0).copied(),
            Some(VirtualPlacement {
                placement_id: 0,
                cols: 2,
                rows: 3,
                z: 0
            })
        );
    }

    #[test]
    fn transmit_then_put_virtual() {
        let mut k = KittyState::default();
        // a=t stores only (no placement).
        assert!(matches!(
            k.feed(&format!("a=t,i=8,f=32,s=1,v=1;{PX}")),
            KittyOut::None
        ));
        // a=p,U=1 registers the virtual placement by id.
        let out = k.feed("a=p,U=1,i=8,c=4,r=1,z=5");
        assert!(matches!(
            out,
            KittyOut::Virtual {
                id: 8,
                placement: 0
            }
        ));
        assert_eq!(
            k.virtual_placement(8, 0).copied(),
            Some(VirtualPlacement {
                placement_id: 0,
                cols: 4,
                rows: 1,
                z: 5
            })
        );
        // Plain a=p (no U) still draws at the cursor.
        assert!(matches!(
            k.feed("a=p,i=8"),
            KittyOut::Place(p) if p.id == Some(8)
        ));
    }

    #[test]
    fn delete_clears_virtual_placement() {
        let mut k = KittyState::default();
        k.feed(&format!("a=T,U=1,i=9,c=1,r=1,f=32,s=1,v=1;{PX}"));
        assert!(k.virtual_placement(9, 0).is_some());
        k.feed("a=d,d=i,i=9");
        assert!(
            k.virtual_placement(9, 0).is_none(),
            "delete-by-id drops the virtual placement too"
        );
    }

    /// Stopping resets the loops played so far, not the loop count the client set
    /// with `v`: a finite animation stopped and run again without `v` plays its
    /// configured passes again, then holds on its last frame (#957).
    #[test]
    fn a_stopped_finite_animation_keeps_its_loop_count() {
        let mut k = KittyState::default();
        k.feed(&format!("a=T,i=3,f=32,s=1,v=1;{PX}"));
        k.feed(&format!("a=f,i=3,f=32,s=1,v=1,z=40;{PX}"));
        k.feed(&format!("a=f,i=3,f=32,s=1,v=1,z=40;{PX}"));
        k.feed("a=a,i=3,r=1,z=40");
        let gaps = [40, 40, 40];
        k.feed("a=a,i=3,c=1,s=3,v=5");
        let run = *k.animation(3).unwrap();
        assert_eq!(run.loops, 4);
        assert_eq!(playback_state(&gaps, &run, 480), (2, false));

        k.feed("a=a,i=3,s=1");
        let stopped = *k.animation(3).unwrap();
        assert!(!stopped.running);
        assert_eq!(stopped.loops, 4, "stop keeps the configured loop count");

        k.feed("a=a,i=3,s=3");
        let again = *k.animation(3).unwrap();
        assert!(again.running);
        assert_eq!(again.loops, 4);
        // The last pass reaches its last frame at 440 ms and holds it.
        assert_eq!(playback_state(&gaps, &again, 439), (1, true));
        assert_eq!(playback_state(&gaps, &again, 440), (2, false));
        assert_eq!(playback_state(&gaps, &again, 10_000), (2, false));

        // `v=1` still makes it loop forever, through a stop as well.
        k.feed("a=a,i=3,s=3,v=1");
        k.feed("a=a,i=3,s=1");
        k.feed("a=a,i=3,s=3");
        let forever = *k.animation(3).unwrap();
        assert_eq!(forever.loops, 0);
        assert_eq!(playback_state(&gaps, &forever, 480), (0, true));
    }

    #[test]
    fn animation_frames_transmit_and_control() {
        let mut k = KittyState::default();
        // Root image (id 3) shown.
        assert!(matches!(
            k.feed(&format!("a=T,i=3,f=32,s=1,v=1;{PX}")),
            KittyOut::Place(_)
        ));
        // Two frames with gaps; neither draws at the cursor (Animate, not
        // Place/None).
        assert!(matches!(
            k.feed(&format!("a=f,i=3,f=32,s=1,v=1,z=40;{PX}")),
            KittyOut::Animate { id: 3 }
        ));
        k.feed(&format!("a=f,i=3,f=32,s=1,v=1,z=-1;{PX}"));
        let fr = k.frames(3);
        assert_eq!(fr.len(), 2);
        assert_eq!(fr[0].gap_ms, 40);
        assert_eq!(fr[1].gap_ms, -1, "z<0 ⇒ gapless");
        assert!(k.frames(99).is_empty());

        // Control: make frame 2 current, run looping 5 times (v=5 ⇒ 4).
        k.feed("a=a,i=3,c=2,s=3,v=5");
        let a = k.animation(3).copied().unwrap();
        assert_eq!(a.current, 2);
        assert!(a.running && !a.loading);
        assert_eq!(a.loops, 4);

        // r>=2 sets a frame's gap; r=1 sets the root frame's gap.
        k.feed("a=a,i=3,r=2,z=48");
        assert_eq!(k.frames(3)[0].gap_ms, 48, "r=2 → frames[0]");
        k.feed("a=a,i=3,r=1,z=70");
        assert_eq!(k.animation(3).unwrap().root_gap, 70, "r=1 → root frame gap");

        // Stop ends the run and keeps the loop count.
        k.feed("a=a,i=3,s=1");
        let a = k.animation(3).copied().unwrap();
        assert!(!a.running);
        assert_eq!(a.loops, 4);

        // d=f deletes one frame. The default is root frame 1, so frame 2 is
        // promoted and keeps its gap; the selected current-frame index shifts.
        assert!(matches!(k.feed("a=d,d=f,i=3"), KittyOut::Animate { id: 3 }));
        assert_eq!(k.frames(3).len(), 1);
        let a = k.animation(3).copied().unwrap();
        assert_eq!(a.root_gap, 48);
        assert_eq!(a.current, 1);
        assert!(k.image(3).is_some());

        // An out-of-range r clamps to the last frame.
        assert!(matches!(
            k.feed("a=d,d=F,i=3,r=999"),
            KittyOut::Animate { id: 3 }
        ));
        assert!(k.frames(3).is_empty());
        assert!(
            k.image(3).is_some(),
            "deleting an extra frame keeps the root"
        );

        // With only a root left, lowercase is a no-op and uppercase deletes
        // the entire image. An id/number is mandatory.
        assert!(matches!(k.feed("a=d,d=f,i=3"), KittyOut::None));
        assert!(matches!(k.feed("a=d,d=f"), KittyOut::None));
        assert!(matches!(
            k.feed("a=d,d=F,i=3"),
            KittyOut::Delete(Delete {
                target: DeleteTarget::Image {
                    id: 3,
                    placement_id: None
                },
                free_data: true,
                ..
            })
        ));
        assert!(k.image(3).is_none());
    }

    #[test]
    fn selected_frame_playback_starts_at_its_gap() {
        let mut kitty = KittyState::default();
        kitty.feed(&format!("a=T,i=7,f=32,s=1,v=1;{PX}"));
        kitty.feed(&format!("a=f,i=7,f=32,s=1,v=1,z=200;{PX}"));
        kitty.feed(&format!("a=f,i=7,f=32,s=1,v=1,z=300;{PX}"));
        kitty.feed("a=a,i=7,r=1,z=100,c=2,s=1");
        kitty.feed("a=a,i=7,s=3");
        let state = kitty.animation(7).unwrap();
        let gaps = [100, 200, 300];
        for (elapsed, expected) in [(0, 1), (199, 1), (200, 2), (499, 2), (500, 0), (600, 1)] {
            assert_eq!(
                current_frame(&gaps, state, elapsed),
                expected,
                "elapsed={elapsed}"
            );
        }
        kitty.feed("a=a,i=7,c=3");
        let state = kitty.animation(7).unwrap();
        assert_eq!(current_frame(&gaps, state, 0), 2);
        assert_eq!(current_frame(&gaps, state, 300), 0);
        let finite = AnimationState {
            loops: 1,
            current: 2,
            ..*state
        };
        assert_eq!(playback_state(&gaps, &finite, 200), (2, false));
        assert_eq!(playback_state(&gaps, &finite, 500), (2, false));
        let loading = AnimationState {
            loading: true,
            loops: 0,
            ..finite
        };
        assert_eq!(playback_state(&gaps, &loading, 500), (2, false));
    }

    #[test]
    fn playback_reports_remaining_transitions() {
        let mut state = AnimationState {
            running: true,
            loops: 2,
            ..Default::default()
        };
        let gaps = [100, 200, -1];
        assert_eq!(playback_state(&gaps, &state, 399), (0, true));
        assert_eq!(playback_state(&gaps, &state, 400), (1, false));
        assert_eq!(playback_state(&gaps, &state, 600), (1, false));
        state.loading = true;
        assert_eq!(playback_state(&gaps, &state, 99), (0, true));
        assert_eq!(playback_state(&gaps, &state, 100), (1, false));
        state.loading = false;
        state.loops = 0;
        assert_eq!(playback_state(&gaps, &state, 600), (0, true));
        assert_eq!(playback_state(&[0, 100, 0], &state, 600), (1, false));
        assert_eq!(playback_state(&[0, -1], &state, 600), (0, false));
        state.running = false;
        state.current = 2;
        assert_eq!(playback_state(&gaps, &state, 0), (1, false));
    }

    #[test]
    fn playback_timing_maps_elapsed_to_frame() {
        let run = |loops, loading| AnimationState {
            current: 1,
            running: true,
            loading,
            loops,
            ..AnimationState::default()
        };
        // Stopped → the selected current frame, clamped.
        let stop = AnimationState {
            current: 3,
            running: false,
            loading: false,
            loops: 0,
            ..AnimationState::default()
        };
        assert_eq!(current_frame(&[10, 10, 10, 10], &stop, 9_999), 2);
        assert_eq!(current_frame(&[], &stop, 0), 0);
        let stop_oob = AnimationState {
            current: 99,
            ..stop
        };
        assert_eq!(current_frame(&[10, 10], &stop_oob, 0), 1, "clamped");

        // Infinite loop over [100,200,300] (total 600).
        let g = [100, 200, 300];
        let inf = run(0, false);
        assert_eq!(current_frame(&g, &inf, 0), 0);
        assert_eq!(current_frame(&g, &inf, 150), 1);
        assert_eq!(current_frame(&g, &inf, 350), 2);
        assert_eq!(current_frame(&g, &inf, 650), 0, "wraps (650 % 600 = 50)");

        // Gapless frame (g<=0) is never displayed, only skipped over.
        let gl = [100, -1, 200];
        assert_eq!(current_frame(&gl, &inf, 50), 0);
        assert_eq!(current_frame(&gl, &inf, 150), 2, "frame 2 is gapless");
        assert_eq!(current_frame(&gl, &inf, 350), 0, "300ms shown cycle");
        // All gapless ⇒ hold on current.
        assert_eq!(current_frame(&[0, -1], &run(0, false), 1234), 0);

        // Finite loop count: freeze on the last shown frame after N passes.
        let g2 = [100, 200]; // total 300
        let fin = run(2, false);
        assert_eq!(current_frame(&g2, &fin, 0), 0);
        assert_eq!(current_frame(&g2, &fin, 250), 1);
        assert_eq!(current_frame(&g2, &fin, 600), 1, "2 passes done → freeze");
        assert_eq!(current_frame(&g2, &fin, 500), 1, "500 % 300 = 200 → f2");

        // Loading mode never loops: holds the last frame at/after the end.
        let load = run(0, true);
        assert_eq!(current_frame(&g2, &load, 50), 0);
        assert_eq!(current_frame(&g2, &load, 250), 1);
        assert_eq!(current_frame(&g2, &load, 900), 1, "loading waits at end");

        // The freeze / loading-hold must land on the last
        // *displayable* frame, skipping a trailing gapless one — the two-pass
        // walk tracks the last `g > 0` index, so guard that directly.
        let g3 = [100, 200, -1]; // displayable: idx 0,1; total 300
        assert_eq!(
            current_frame(&g3, &run(1, false), 999),
            1,
            "finite-loop freeze skips a trailing gapless frame"
        );
        assert_eq!(
            current_frame(&g3, &run(0, true), 999),
            1,
            "loading-hold skips a trailing gapless frame"
        );
    }

    #[test]
    fn relative_placement_recorded_and_lifetime() {
        let mut k = KittyState::default();
        // Parent image 1 (placement 1) and child image 2.
        k.feed(&format!("a=T,i=1,f=32,s=1,v=1;{PX}"));
        k.feed(&format!("a=t,i=2,f=32,s=1,v=1;{PX}"));
        // Relative placement: image 2 / placement 7, parent = img 1 / p 1,
        // offset 3 right, -2 up. Drawn nowhere now (Relative, not Place).
        assert!(matches!(
            k.feed("a=p,i=2,p=7,P=1,Q=1,H=3,V=-2"),
            KittyOut::Relative {
                id: 2,
                placement: 7
            }
        ));
        assert_eq!(
            k.relative_placement(2, 7).copied(),
            Some(RelativePlacement {
                parent_img: 1,
                parent_placement: 1,
                h: 3,
                v: -2,
                z: 0,
                params: PlacementParams::default(),
            })
        );
        // Deleting the parent image cascades: the relative is dropped.
        k.feed("a=d,d=i,i=1");
        assert!(
            k.relative_placement(2, 7).is_none(),
            "relative dies with its parent"
        );

        // A relative whose own image is deleted also goes away.
        k.feed("a=p,i=2,p=8,P=9,Q=1");
        assert!(k.relative_placement(2, 8).is_some());
        k.feed("a=d,d=i,i=2");
        assert!(k.relative_placement(2, 8).is_none());
    }

    #[test]
    fn zero_parent_id_is_no_parent() {
        // `P` defaults to 0, like the other ids, so a client that spells out
        // every default gets an ordinary or virtual placement.
        let mut k = KittyState::default();
        assert!(matches!(
            k.feed(&format!("a=T,i=1,f=32,s=1,v=1,P=0;{PX}")),
            KittyOut::Place(_)
        ));
        assert!(matches!(
            k.feed("a=p,i=1,p=3,U=1,P=0"),
            KittyOut::Virtual {
                id: 1,
                placement: 3
            }
        ));
        assert!(k.relative_placement(1, 0).is_none());
        // A non-zero parent still makes a relative placement, and a virtual
        // placement still cannot have one.
        assert!(matches!(
            k.feed("a=p,i=1,p=4,P=1"),
            KittyOut::Relative {
                id: 1,
                placement: 4
            }
        ));
        assert!(matches!(k.feed("a=p,i=1,p=5,U=1,P=1"), KittyOut::None));
    }

    #[test]
    fn relative_placement_deletion_cascades_through_the_full_budget() {
        let mut state = KittyState::default();
        let cap = state.budget.limits().placements as u32;
        state.feed(&format!("a=t,i=1,f=32,s=1,v=1;{PX}"));
        for placement in 1..=cap {
            assert!(matches!(
                state.feed(&format!(
                    "a=p,i=1,p={placement},P=1,Q={}",
                    placement.saturating_sub(1)
                )),
                KittyOut::Relative { .. }
            ));
        }

        state.feed("a=d,d=i,i=1,p=1");

        for placement in 1..=cap {
            assert!(state.relative_placement(1, placement).is_none());
        }
    }

    #[test]
    fn relative_deletion_closure_preserves_protocol_parent_semantics() {
        let key = |image_id, placement_id| PlacementKey {
            image_id,
            placement_id,
        };
        let relations = [
            (key(2, 1), key(1, 7)),
            (key(3, 1), key(2, 1)),
            // Q=0 is tied to any removed placement of image 3.
            (key(4, 1), key(3, 0)),
            // This cycle is disconnected from the removed root and survives.
            (key(5, 1), key(6, 1)),
            (key(6, 1), key(5, 1)),
            // A missing parent also survives until that concrete key is removed.
            (key(7, 1), key(99, 4)),
        ];

        let removed = relative_deletion_closure(relations, [key(1, 7), key(1, 7)]);

        assert_eq!(
            removed,
            HashSet::from([key(1, 7), key(2, 1), key(3, 1), key(4, 1)])
        );

        let cycle_removed = relative_deletion_closure(relations, [key(5, 1)]);
        assert_eq!(cycle_removed, HashSet::from([key(5, 1), key(6, 1)]));

        let missing_parent_removed = relative_deletion_closure(relations, [key(99, 4)]);
        assert_eq!(
            missing_parent_removed,
            HashSet::from([key(7, 1), key(99, 4)])
        );
    }

    #[test]
    fn reflow_clears_relative_anchors_but_preserves_virtual_prototypes() {
        let mut k = KittyState::default();
        k.feed(&format!("a=T,U=1,i=1,p=3,c=1,r=1,f=32,s=1,v=1;{PX}"));
        k.feed(&format!("a=t,i=2,f=32,s=1,v=1;{PX}"));
        k.feed("a=p,i=2,p=7,P=1,Q=3,H=1,V=1");
        assert!(k.virtual_placement(1, 3).is_some());
        assert!(k.relative_placement(2, 7).is_some());

        k.clear_relative_placements();

        assert!(k.relative_placement(2, 7).is_none());
        assert!(k.virtual_placement(1, 3).is_some());
        assert!(k.image(1).is_some());
        assert!(k.image(2).is_some());
    }

    #[test]
    fn placement_geometry_is_preserved_for_put_transmit_and_relative_commands() {
        let expected = PlacementParams {
            source_x: 1,
            source_y: 2,
            source_width: 30,
            source_height: 40,
            columns: 5,
            rows: 6,
            cell_x_offset: 7,
            cell_y_offset: 8,
            suppress_cursor_movement: true,
        };
        let controls = "x=1,y=2,w=30,h=40,c=5,r=6,X=7,Y=8,C=1";

        let mut state = KittyState::default();
        state.feed(&format!("a=t,i=1,f=32,s=1,v=1;{PX}"));
        let put = state.feed(&format!("a=p,i=1,{controls}"));
        assert!(matches!(
            put,
            KittyOut::Place(Placed {
                geometry: PlacementGeometry::Kitty(params),
                ..
            }) if params == expected
        ));

        let transmitted = state.feed(&format!("a=T,i=2,f=32,s=1,v=1,{controls};{PX}"));
        assert!(matches!(
            transmitted,
            KittyOut::Place(Placed {
                geometry: PlacementGeometry::Kitty(params),
                ..
            }) if params == expected
        ));

        state.feed(&format!("a=t,i=3,f=32,s=1,v=1;{PX}"));
        assert!(matches!(
            state.feed(&format!("a=p,i=3,p=9,P=1,Q=0,{controls}")),
            KittyOut::Relative {
                id: 3,
                placement: 9
            }
        ));
        assert_eq!(
            state
                .relative_placement(3, 9)
                .map(|placement| placement.params),
            Some(expected)
        );
    }

    #[test]
    fn frame_composition_uses_uppercase_source_and_lowercase_destination_offsets() {
        use base64::Engine;
        let encode = |pixels: &[u8]| base64::engine::general_purpose::STANDARD.encode(pixels);
        let red = [255, 0, 0, 255];
        let mut state = KittyState::default();
        state.feed(&format!("a=T,i=11,f=32,s=2,v=2;{}", encode(&red.repeat(4))));
        let frame = [
            0, 0, 255, 255, 0, 255, 0, 255, 255, 255, 0, 255, 128, 0, 128, 255,
        ];
        state.feed(&format!("a=f,i=11,f=32,s=2,v=2;{}", encode(&frame)));
        state.feed("a=c,i=11,r=2,c=1,w=1,h=1,X=1,Y=1,x=0,y=0,C=1");
        let mut expected = red.repeat(4);
        expected[..4].copy_from_slice(&frame[12..16]);
        assert_eq!(state.image(11).unwrap().rgba.as_slice(), expected);
        state.feed("a=c,i=11,r=2,c=1,w=1,h=1,X=0,Y=0,x=1,y=1,C=1");
        expected[12..16].copy_from_slice(&frame[..4]);
        assert_eq!(state.image(11).unwrap().rgba.as_slice(), expected);
        assert_eq!(state.frames(11)[0].img.rgba.as_slice(), frame);
    }

    #[test]
    fn new_animation_frames_default_to_forty_ms_without_changing_root_gap() {
        let mut state = KittyState::default();
        state.feed(&format!("a=T,i=12,f=32,s=1,v=1;{PX}"));
        state.feed(&format!("a=f,i=12,f=32,s=1,v=1;{PX}"));
        state.feed(&format!("a=f,i=12,f=32,s=1,v=1,z=0;{PX}"));
        state.feed(&format!("a=f,i=12,f=32,s=1,v=1,z=-1;{PX}"));
        assert_eq!(
            state
                .frames(12)
                .iter()
                .map(|f| f.gap_ms)
                .collect::<Vec<_>>(),
            [40, 40, -1]
        );
        let stopped = state.animation(12).copied().unwrap_or_default();
        assert_eq!(stopped.root_gap, 0);
        state.feed("a=a,i=12,s=3");
        let running = state.animation(12).unwrap();
        let gaps: Vec<_> = std::iter::once(running.root_gap)
            .chain(state.frames(12).iter().map(|frame| frame.gap_ms))
            .collect();
        assert_eq!(current_frame(&gaps, running, 0), 1);
        assert_eq!(current_frame(&gaps, running, 40), 2);
        assert_eq!(current_frame(&gaps, running, 80), 1);
    }

    #[test]
    fn frame_edits_with_omitted_or_zero_gap_preserve_existing_timing() {
        let mut state = KittyState::default();
        state.feed(&format!("a=T,i=13,f=32,s=1,v=1;{PX}"));
        state.feed("a=a,i=13,r=1,z=70");
        state.feed(&format!("a=f,i=13,f=32,s=1,v=1,z=37;{PX}"));
        for gap in ["", ",z=0"] {
            state.feed(&format!("a=f,i=13,r=1,X=1,f=32,s=1,v=1{gap};{PX}"));
            assert_eq!(state.animation(13).unwrap().root_gap, 70);
            state.feed(&format!("a=f,i=13,r=2,X=1,f=32,s=1,v=1{gap};{PX}"));
            assert_eq!(state.frames(13)[0].gap_ms, 37);
        }
    }

    #[test]
    fn partial_rect_frame_and_compose() {
        use base64::Engine;
        let b = |v: &[u8]| base64::engine::general_purpose::STANDARD.encode(v);
        let mut k = KittyState::default();
        // Base image: 2×1, pixels black then white.
        let base = b(&[0, 0, 0, 255, 255, 255, 255, 255]);
        k.feed(&format!("a=T,i=1,f=32,s=2,v=1;{base}"));
        // Partial frame: replace just pixel (1,0) with red over the base
        // (c=1 = root background, x=1, X=1 replace), 1×1 patch.
        let red = b(&[255, 0, 0, 255]);
        k.feed(&format!("a=f,i=1,c=1,x=1,X=1,f=32,s=1,v=1,z=30;{red}"));
        let fr = k.frames(1);
        assert_eq!(fr.len(), 1);
        assert_eq!(fr[0].gap_ms, 30);
        // Frame = base with (1,0) → red; (0,0) still black.
        assert_eq!(&fr[0].img.rgba[0..4], &[0, 0, 0, 255]);
        assert_eq!(&fr[0].img.rgba[4..8], &[255, 0, 0, 255]);
        assert_eq!((fr[0].img.width, fr[0].img.height), (2, 1));

        // a=c: copy frame-2's pixel (0,0) onto the root at (0,0), replace.
        k.feed("a=c,i=1,r=2,c=1,w=1,h=1,C=1");
        assert_eq!(
            &k.image(1).unwrap().rgba[0..4],
            &[0, 0, 0, 255],
            "frame2(0,0) is black → root(0,0) stays black"
        );
        // Copy frame-2's red pixel (1,0) onto root (0,0).
        k.feed("a=c,i=1,r=2,c=1,w=1,h=1,X=1,C=1");
        assert_eq!(
            &k.image(1).unwrap().rgba[0..4],
            &[255, 0, 0, 255],
            "root(0,0) now red from frame2(1,0)"
        );

        // Editing an existing frame in place (r=2) updates its gap too.
        k.feed(&format!("a=f,i=1,r=2,x=0,X=1,f=32,s=1,v=1,z=99;{red}"));
        assert_eq!(k.frames(1).len(), 1, "r=2 edits, does not append");
        assert_eq!(k.frames(1)[0].gap_ms, 99);
        assert_eq!(&k.frames(1)[0].img.rgba[0..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn partial_frame_refuses_a_canvas_that_cannot_fit_and_retries() {
        let b = |v: &[u8]| base64::engine::general_purpose::STANDARD.encode(v);
        for (x, y) in [(0, 0), (1, 1)] {
            let limits = crate::GraphicsLimits {
                image_bytes: 64,
                retained_bytes: 160,
                process_cpu_bytes: 1024,
                transient_cpu_bytes: 1024,
                ..crate::GraphicsLimits::default()
            };
            let budget = crate::GraphicsBudget::isolated(limits).unwrap();
            let mut state = KittyState::new(budget.clone());
            let base = b(&[17; 64]);
            state.feed(&format!("a=t,i=7,f=32,s=4,v=4;{base}"));
            let held = [
                ImageData::solid_with_budget(10, 1, [23; 4], &budget).unwrap(),
                ImageData::solid_with_budget(10, 1, [29; 4], &budget).unwrap(),
            ];
            assert_eq!(budget.usage(), (144, 144, 0, 0));
            let patch = b(&[255, 0, 0, 255]);
            let command = format!("a=f,i=7,f=32,s=1,v=1,x={x},y={y},X=1,z=30;{patch}");

            let refused = state.feed(&command);
            assert!(
                state.frames(7).is_empty(),
                "failed canvas allocation stored dimensions {:?}",
                state
                    .frames(7)
                    .iter()
                    .map(|f| (f.img.width, f.img.height))
                    .collect::<Vec<_>>()
            );
            assert!(matches!(refused, KittyOut::None));
            let root = state.image(7).unwrap();
            assert_eq!((root.width, root.height), (4, 4));
            assert_eq!(root.rgba.as_slice(), &[17; 64]);
            assert_eq!(budget.usage(), (144, 144, 0, 0));

            drop(held);
            assert_eq!(budget.usage(), (64, 64, 0, 0));
            assert!(matches!(state.feed(&command), KittyOut::Animate { id: 7 }));
            let frames = state.frames(7);
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].gap_ms, 30);
            assert_eq!((frames[0].img.width, frames[0].img.height), (4, 4));
            let mut expected = [0; 64];
            let offset = ((y * 4 + x) * 4) as usize;
            expected[offset..offset + 4].copy_from_slice(&[255, 0, 0, 255]);
            assert_eq!(frames[0].img.rgba.as_slice(), &expected);
            assert_eq!(budget.usage(), (128, 128, 0, 0));
            drop(state);
            assert_eq!(budget.usage(), (0, 0, 0, 0));
        }
    }

    #[test]
    fn editing_root_animation_frame_replaces_the_base() {
        use base64::Engine;
        let b = |v: &[u8]| base64::engine::general_purpose::STANDARD.encode(v);
        let mut state = KittyState::default();
        let base = b(&[0, 0, 0, 255, 255, 255, 255, 255]);
        state.feed(&format!("a=T,i=8,f=32,s=2,v=1;{base}"));

        let red = b(&[255, 0, 0, 255]);
        state.feed(&format!("a=f,i=8,r=1,x=1,X=1,f=32,s=1,v=1,z=73;{red}"));

        assert!(state.frames(8).is_empty(), "r=1 must not append a frame");
        let root = state.image(8).expect("edited root image");
        assert_eq!(&root.rgba[0..4], &[0, 0, 0, 255]);
        assert_eq!(&root.rgba[4..8], &[255, 0, 0, 255]);
        assert_eq!(state.animation(8).expect("animation state").root_gap, 73);
    }

    #[test]
    fn chunked_frame_transmission() {
        let mut k = KittyState::default();
        k.feed(&format!("a=T,i=4,f=32,s=1,v=1;{PX}"));
        // Frame split across chunks (m=1 continuation).
        assert!(matches!(
            k.feed("a=f,i=4,f=32,s=1,v=1,m=1;AQID"),
            KittyOut::None
        ));
        assert!(k.frames(4).is_empty(), "incomplete frame not stored yet");
        k.feed("m=0;BA==");
        assert_eq!(k.frames(4).len(), 1, "frame completes on final chunk");
    }

    /// A full 64 MiB RGBA image still fits after base64's 4/3 expansion.
    #[test]
    fn kitty_payload_cap_fits_max_rgba_base64_with_margin() {
        let limits = crate::GraphicsLimits::default();
        let realistic_max_base64 = limits.image_bytes.div_ceil(3) * 4;
        assert!(
            limits.transmission_bytes > realistic_max_base64,
            "cap {} must fit a max-size RGBA base64 payload ({})",
            limits.transmission_bytes,
            realistic_max_base64
        );
        assert!(limits.in_flight_bytes >= limits.transmission_bytes);
        assert!(limits.in_flight_bytes < limits.in_flight_slots * limits.transmission_bytes);
    }

    /// Animation controls for existing roots must keep the playback map within
    /// the placement limit while allowing updates to already-tracked ids.
    #[test]
    fn kitty_anim_slot_cap_holds_against_distinct_id_flood() {
        let mut k = KittyState::default();
        let cap = k.budget.limits().placements;
        for id in 1..=cap as u32 {
            k.feed(&format!("a=t,i={id},q=2,f=32,s=1,v=1;{PX}"));
            assert!(matches!(
                k.feed(&format!("a=a,i={id},s=2")),
                KittyOut::Animate { .. }
            ));
        }
        assert_eq!(k.anim_len_for_test(), cap);
        // Isolate playback admission from root eviction, which would otherwise
        // retire an existing animation before this command reaches its limit.
        let overflow = cap as u32 + 1;
        k.store.insert(
            overflow,
            ImageData::solid_with_budget(1, 1, [0; 4], &k.budget).unwrap(),
        );
        assert!(matches!(
            k.feed(&format!("a=a,i={overflow},s=2")),
            KittyOut::None
        ));
        assert_eq!(
            k.anim_len_for_test(),
            cap,
            "anim id {overflow} past saturation must be refused"
        );
        assert!(matches!(k.feed("a=a,i=1,s=1"), KittyOut::Animate { id: 1 }));
        assert!(!k.anim.get(&1).unwrap().running);
        assert_eq!(
            k.anim_len_for_test(),
            cap,
            "update to existing id must not grow the map"
        );
    }

    /// Drift guard: completing more distinct `a=T` transmissions than the
    /// `placements` limit must not grow `store` past the cap. An update to an
    /// already-stored id is still accepted (replaces in place; no growth).
    #[test]
    fn kitty_stored_images_cap_holds_against_distinct_id_flood() {
        let mut k = KittyState::default();
        let cap = k.budget.limits().placements;
        // Fill the store to the cap with distinct ids.
        for id in 1..=cap as u32 {
            k.feed(&format!("a=T,i={id},f=32,s=1,v=1;{PX}"));
        }
        assert_eq!(k.store_len_for_test(), cap);
        // One more distinct id evicts the oldest image; map size is unchanged.
        let overflow = cap as u32 + 1;
        k.feed(&format!("a=T,i={overflow},f=32,s=1,v=1;{PX}"));
        assert_eq!(
            k.store_len_for_test(),
            cap,
            "distinct id {overflow} must preserve the stored-image ceiling"
        );
        // Update to an existing id: accepted (replaces in place);
        // map size still unchanged.
        k.feed("a=T,i=1,f=32,s=1,v=1;AQIDBA==");
        assert_eq!(
            k.store_len_for_test(),
            cap,
            "update to existing id must replace in place (no growth)"
        );
    }

    #[test]
    fn kitty_stored_image_cap_keeps_new_images_addressable_by_evicting_oldest() {
        let mut k = KittyState::default();
        let cap = k.budget.limits().placements;
        for id in 1..=cap as u32 {
            k.feed(&format!("a=T,i={id},f=32,s=1,v=1;{PX}"));
        }
        assert!(matches!(k.feed("a=p,i=1"), KittyOut::Place(p) if p.id == Some(1)));
        let overflow = cap as u32 + 1;
        let KittyOut::Place(placed) = k.feed(&format!("a=T,i={overflow},f=32,s=1,v=1;{PX}")) else {
            panic!("new image must replace an older unplaced root");
        };
        assert_eq!(placed.id, Some(overflow));
        assert_eq!(k.store.len(), cap);
        assert!(k.image(1).is_none());
        assert!(k.image(2).is_some());
        assert!(k.image(overflow).is_some());
        assert!(
            matches!(k.feed(&format!("a=p,i={overflow}")), KittyOut::Place(p) if p.id == Some(overflow))
        );
        assert!(
            matches!(k.feed(&format!("a=T,U=1,i={overflow},c=1,r=1,f=32,s=1,v=1;{PX}")), KittyOut::Virtual { id, .. } if id == overflow)
        );
        assert!(k.virtual_placement(overflow, 0).is_some());
        assert_eq!(k.store.len(), cap);
    }

    #[test]
    fn admitted_named_placements_reconcile_decoder_forms_at_capacity() {
        let budget = crate::GraphicsBudget::isolated(crate::GraphicsLimits {
            placements: 1,
            ..crate::GraphicsLimits::default()
        })
        .unwrap();
        let mut state = KittyState::new(budget);
        state.feed(&format!("a=t,i=7,f=32,s=1,v=1;{PX}"));
        for (command, virtual_form, relative_form) in [
            ("a=p,i=7,p=1,U=1,c=1,r=1", true, false),
            ("a=p,i=7,p=1,P=8,Q=2", false, true),
            ("a=p,i=7,p=1,U=1,c=1,r=1", true, false),
            ("a=p,i=7,p=1,C=1", false, false),
        ] {
            assert!(!matches!(state.feed(command), KittyOut::None));
            assert_eq!(state.virtual_placement(7, 1).is_some(), virtual_form);
            assert_eq!(state.relative_placement(7, 1).is_some(), relative_form);
            if virtual_form {
                let result = state.feed_command(Command::parse("a=p,i=7,p=1,P=8,Q=2").unwrap());
                let CommandCompletion::Placement(completion) = result.completion else {
                    panic!("replacement must reach admission");
                };
                state.finish_placement(completion, CommandStatus::MissingParent);
                assert!(state.virtual_placement(7, 1).is_some());
                assert!(state.relative_placement(7, 1).is_none());
            }
        }
    }

    #[test]
    fn virtual_and_relative_placements_share_one_count_budget() {
        let mut k = KittyState::default();
        let cap = k.budget.limits().placements;
        k.feed(&format!("a=t,i=1,f=32,s=1,v=1;{PX}"));
        for placement in 1..=cap as u32 {
            k.feed(&format!("a=p,U=1,i=1,p={placement},c=1,r=1"));
        }
        k.feed("a=p,i=1,p=0,P=1,Q=0");
        assert!(k.relative_placement(1, 0).is_none());
        // Updating an admitted placement does not consume another slot.
        k.feed("a=p,U=1,i=1,p=1,c=2,r=2");
        assert_eq!(k.virtual_placement(1, 1).map(|p| p.cols), Some(2));
    }

    #[test]
    fn unknown_placements_do_not_consume_the_valid_placement_budget() {
        let mut k = KittyState::default();
        let cap = k.budget.limits().placements;
        for id in 1..=cap as u32 + 32 {
            assert!(matches!(
                k.feed(&format!("a=p,U=1,i={id},c=1,r=1")),
                KittyOut::None
            ));
            assert!(matches!(
                k.feed(&format!("a=p,i={id},p=1,P=1000,Q=0")),
                KittyOut::None
            ));
        }

        k.feed(&format!("a=t,i=1000,f=32,s=1,v=1;{PX}"));
        assert!(matches!(
            k.feed("a=p,U=1,i=1000,p=1,c=1,r=1"),
            KittyOut::Virtual {
                id: 1000,
                placement: 1
            }
        ));
        assert!(matches!(
            k.feed("a=p,i=1000,p=2,P=1000,Q=1"),
            KittyOut::Relative {
                id: 1000,
                placement: 2
            }
        ));
        assert!(k.virtual_placement(1000, 1).is_some());
        assert!(k.relative_placement(1000, 2).is_some());
    }

    /// Drift guard: chaining more frame transmissions for one image than the
    /// `animation_frames` limit must not grow the `frames[id]` Vec past the
    /// cap. Verifies the silent-drop behavior so a hostile PTY emitter can't
    /// OOM kettle by spamming `a=f` frames at one id.
    #[test]
    fn kitty_frames_per_image_cap_holds_against_flood() {
        let mut k = KittyState::default();
        let cap = k.budget.limits().animation_frames;
        // Establish the base image (`a=T` transmit).
        k.feed(&format!("a=T,i=7,f=32,s=1,v=1;{PX}"));
        // Spam more than the cap's worth of frames; each is a tiny
        // 1×1 RGBA frame so the test allocation stays modest.
        for _ in 0..(cap + 16) {
            k.feed(&format!("a=f,i=7,f=32,s=1,v=1;{PX}"));
        }
        assert_eq!(
            k.frames(7).len(),
            cap,
            "frames Vec for one id must clamp at MAX_FRAMES_PER_IMAGE"
        );
    }

    #[test]
    fn a_refused_frame_builds_no_root_sized_canvas() {
        // A frame smaller than its root is composed on a root-sized canvas.
        // When the frame cannot be stored anyway, building that canvas first
        // costs a full root fill or copy per tiny command (64 MiB at most).
        let limits = crate::GraphicsLimits {
            animation_frames: 2,
            ..crate::GraphicsLimits::default()
        };
        let budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let mut k = KittyState::new(budget.clone());
        let root_bytes = 64 * 64 * 4;
        let root = base64::engine::general_purpose::STANDARD.encode(vec![0u8; root_bytes]);
        k.feed(&format!("a=t,i=1,f=32,s=64,v=64;{root}"));
        for _ in 0..2 {
            k.feed(&format!("a=f,i=1,f=32,s=1,v=1;{PX}"));
        }
        assert_eq!(k.frames(1).len(), 2);
        let held = budget.usage().0;
        for control in ["a=f,i=1,f=32,s=1,v=1", "a=f,i=1,f=32,s=1,v=1,c=1"] {
            k.feed(&format!("{control};{PX}"));
            assert_eq!(k.frames(1).len(), 2);
            assert_eq!(budget.usage().0, held);
            assert!(
                budget.process_cpu_peak() < held + root_bytes,
                "{control}: a refused frame reserved a root-sized canvas"
            );
        }
        // Without room, a frame on a background that does not exist is still
        // refused for that, the reply it got when the canvas came first.
        let missing = format!("a=f,i=1,f=32,s=1,v=1,c=99;{PX}");
        assert!(matches!(
            k.feed_command(Command::parse(&missing).unwrap()).completion,
            CommandCompletion::Finished(Some(CommandReply {
                status: CommandStatus::InvalidFrameGeometry,
                ..
            }))
        ));
    }

    #[test]
    fn kitty_animation_byte_budget_rejects_limit_plus_one_frame() {
        let limits = crate::GraphicsLimits {
            image_bytes: 4,
            animation_bytes: 8,
            retained_bytes: 64,
            ..crate::GraphicsLimits::default()
        };
        let budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let mut k = KittyState::new(budget);
        k.feed(&format!("a=T,i=7,f=32,s=1,v=1;{PX}"));
        for _ in 0..3 {
            k.feed(&format!("a=f,i=7,f=32,s=1,v=1;{PX}"));
        }
        assert_eq!(
            k.frames(7).len(),
            2,
            "third 4-byte frame exceeds 8-byte cap"
        );
    }

    /// Drift guard: a hostile PTY emitter that fires
    /// `GraphicsLimits::in_flight_slots + 1` distinct `i=` values (each
    /// with a single `m=1` chunk that never receives its `m=0` terminator)
    /// must not grow the `in_flight` HashMap past the cap. Brand-new
    /// ids past the saturation point are refused; continuation chunks
    /// for already-tracked ids still work.
    #[test]
    fn kitty_in_flight_slot_cap_refuses_new_ids_past_saturation() {
        let mut k = KittyState::default();
        let cap = k.budget.limits().in_flight_slots;
        // Fill `cap` distinct ids, each with an `m=1`
        // chunk so the slot is held open.
        for id in 1..=cap as u32 {
            k.feed(&format!("a=T,i={id},f=32,s=1,v=1,m=1;AQID"));
        }
        assert_eq!(
            k.in_flight_len_for_test(),
            cap,
            "first MAX_IN_FLIGHT_SLOTS distinct ids should all be tracked"
        );
        // One more distinct id is refused without growing the map.
        let overflow_id = cap as u32 + 1;
        k.feed(&format!("a=T,i={overflow_id},f=32,s=1,v=1,m=1;AQID"));
        assert_eq!(
            k.in_flight_len_for_test(),
            cap,
            "id {overflow_id} past the saturation point must be refused"
        );
        // A continuation chunk for an already-tracked id still works. The
        // final m=0 chunk for id=1 completes the upload and frees its slot.
        k.feed("i=1,m=0;BA==");
        assert_eq!(
            k.in_flight_len_for_test(),
            cap - 1,
            "completing id=1 should free a slot"
        );
    }

    #[test]
    fn kitty_in_flight_byte_cap_preflights_exact_limit_and_one_past() {
        let limits = crate::GraphicsLimits {
            transmission_bytes: 64,
            in_flight_bytes: 96,
            ..crate::GraphicsLimits::default()
        };
        let budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let mut k = KittyState::new(budget.clone());
        for id in [1, 2] {
            let control = format!("i={id},m=1");
            let payload = "A".repeat(48 - control.len());
            k.feed(&format!("{control};{payload}"));
        }
        assert_eq!(k.in_flight_len_for_test(), 2);
        assert_eq!(budget.usage().0, limits.in_flight_bytes);

        // The next byte is rejected before either String can grow, and the
        // offending slot is dropped to make forward progress.
        k.feed("i=2,m=1;A");
        assert_eq!(k.in_flight_len_for_test(), 1);
        assert_eq!(budget.usage().0, 48);
    }

    #[test]
    fn kitty_chunk_payload_cap_drops_oversize_in_flight() {
        let limits = crate::GraphicsLimits {
            transmission_bytes: 64,
            in_flight_bytes: 96,
            ..crate::GraphicsLimits::default()
        };
        let budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let mut k = KittyState::new(budget);
        let oversize = "A".repeat(limits.transmission_bytes + 1);
        let out = k.feed(&format!("a=T,i=99,f=32,s=1,v=1,m=1;{oversize}"));
        assert!(matches!(out, KittyOut::None));
        // A normal final chunk for the same id must NOT reassemble the
        // dropped payload — the slot was cleared by the cap.
        let out2 = k.feed("m=0;AAAA");
        assert!(matches!(out2, KittyOut::None));
    }

    fn expect_delete(out: KittyOut) -> Delete {
        match out {
            KittyOut::Delete(delete) => delete,
            _ => panic!("expected kitty delete request"),
        }
    }

    #[test]
    fn kitty_delete_parser_covers_every_spatial_and_id_selector() {
        let cases = [
            ("a=d", DeleteTarget::Visible, false),
            ("a=d,d=A", DeleteTarget::Visible, true),
            (
                "a=d,d=i,i=9,p=7",
                DeleteTarget::Image {
                    id: 9,
                    placement_id: Some(7),
                },
                false,
            ),
            (
                "a=d,d=I,i=9",
                DeleteTarget::Image {
                    id: 9,
                    placement_id: None,
                },
                true,
            ),
            ("a=d,d=c", DeleteTarget::Cursor, false),
            ("a=d,d=C", DeleteTarget::Cursor, true),
            ("a=d,d=p,x=3,y=4", DeleteTarget::Cell { x: 3, y: 4 }, false),
            (
                "a=d,d=Q,x=3,y=4,z=-2",
                DeleteTarget::CellAtZ { x: 3, y: 4, z: -2 },
                true,
            ),
            (
                "a=d,d=r,x=2,y=5",
                DeleteTarget::IdRange { first: 2, last: 5 },
                false,
            ),
            (
                "a=d,d=R,x=2,y=5",
                DeleteTarget::IdRange { first: 2, last: 5 },
                true,
            ),
            ("a=d,d=x,x=8", DeleteTarget::Column { x: 8 }, false),
            ("a=d,d=X,x=8", DeleteTarget::Column { x: 8 }, true),
            ("a=d,d=y,y=6", DeleteTarget::Row { y: 6 }, false),
            ("a=d,d=Y,y=6", DeleteTarget::Row { y: 6 }, true),
            ("a=d,d=z,z=-1", DeleteTarget::ZIndex { z: -1 }, false),
            ("a=d,d=Z,z=-1", DeleteTarget::ZIndex { z: -1 }, true),
        ];
        for (command, target, free_data) in cases {
            let mut state = KittyState::default();
            let delete = expect_delete(state.feed(command));
            assert_eq!(delete.target, target, "{command}");
            assert_eq!(delete.free_data, free_data, "{command}");
        }
    }

    #[test]
    fn image_numbers_select_the_newest_image_and_uppercase_frees_data() {
        let mut state = KittyState::default();
        let first = match state.feed(&format!("a=T,I=77,f=32,s=1,v=1;{PX}")) {
            KittyOut::Place(placed) => placed.id.expect("generated id"),
            _ => panic!("first numbered transmission was not displayed"),
        };
        let second = match state.feed(&format!("a=T,I=77,f=32,s=1,v=1;{PX}")) {
            KittyOut::Place(placed) => placed.id.expect("generated id"),
            _ => panic!("second numbered transmission was not displayed"),
        };
        assert_ne!(first, second, "an image number is not a unique image id");
        assert!(matches!(
            state.feed("a=p,I=77"),
            KittyOut::Place(Placed {
                id: Some(id),
                ..
            }) if id == second
        ));

        let soft = expect_delete(state.feed("a=d,d=n,I=77"));
        assert_eq!(
            soft.target,
            DeleteTarget::Image {
                id: second,
                placement_id: None
            }
        );
        assert!(!soft.free_data);
        assert!(state.image(second).is_some());

        let hard = expect_delete(state.feed("a=d,d=N,I=77"));
        assert!(hard.free_data);
        assert!(state.image(second).is_none());
        assert!(matches!(
            state.feed("a=p,I=77"),
            KittyOut::Place(Placed {
                id: Some(id),
                ..
            }) if id == first
        ));
    }

    #[test]
    fn lowercase_delete_retains_data_uppercase_delete_frees_it() {
        let mut state = KittyState::default();
        state.feed(&format!("a=T,i=41,f=32,s=1,v=1;{PX}"));
        let soft = expect_delete(state.feed("a=d,d=i,i=41"));
        assert!(!soft.free_data);
        assert!(state.image(41).is_some());
        assert!(matches!(
            state.feed("a=p,i=41,p=3"),
            KittyOut::Place(Placed {
                placement_id: 3,
                ..
            })
        ));

        let hard = expect_delete(state.feed("a=d,d=I,i=41"));
        assert!(hard.free_data);
        assert!(state.image(41).is_none());
        assert!(matches!(state.feed("a=p,i=41"), KittyOut::None));
    }

    #[test]
    fn every_delete_aborts_image_and_frame_partial_uploads() {
        let mut state = KittyState::default();
        state.feed(&format!("a=t,i=2,f=32,s=1,v=1;{PX}"));
        state.feed("a=T,i=1,f=32,s=1,v=1,m=1;AQID");
        state.feed("a=f,i=2,f=32,s=1,v=1,m=1;AQID");
        assert_eq!(state.in_flight_len_for_test(), 1);
        assert!(state.frame_in_flight.is_some());

        expect_delete(state.feed("a=d,d=x,x=1"));
        assert_eq!(state.in_flight_len_for_test(), 0);
        assert!(state.frame_in_flight.is_none());
        assert!(matches!(state.feed("i=1,m=0;BA=="), KittyOut::None));
        assert!(state.image(1).is_none());
        assert!(matches!(state.feed("m=0;BA=="), KittyOut::None));
        assert!(state.frames(2).is_empty());
    }

    #[test]
    fn named_virtual_placements_delete_independently() {
        let mut state = KittyState::default();
        state.feed(&format!("a=t,i=5,f=32,s=1,v=1;{PX}"));
        state.feed("a=p,U=1,i=5,p=1,c=1,r=1");
        state.feed("a=p,U=1,i=5,p=2,c=2,r=2");
        assert!(state.virtual_placement(5, 1).is_some());
        assert!(state.virtual_placement(5, 2).is_some());

        expect_delete(state.feed("a=d,d=i,i=5,p=1"));
        assert!(state.virtual_placement(5, 1).is_none());
        assert!(state.virtual_placement(5, 2).is_some());
        assert!(state.image(5).is_some(), "soft delete retains pixels");
    }

    #[test]
    fn spatial_physical_delete_does_not_alias_anonymous_virtual_placement() {
        let mut state = KittyState::default();
        state.feed(&format!("a=t,i=5,f=32,s=1,v=1;{PX}"));
        state.feed("a=p,U=1,i=5,p=0,c=1,r=1");
        state.feed(&format!("a=t,i=6,f=32,s=1,v=1;{PX}"));
        state.feed("a=p,i=6,p=7,P=5,Q=0");
        assert!(state.virtual_placement(5, 0).is_some());
        assert!(state.relative_placement(6, 7).is_some());

        // Core selected an ordinary p=0 placement at a cursor/cell. The
        // virtual p=0 ref is a distinct placement and spatial selectors must
        // never remove it, while relative descendants of the physical parent
        // still lose their ancestry.
        state.apply_delete_result(
            &[PlacementKey {
                image_id: 5,
                placement_id: 0,
            }],
            &[],
        );
        assert!(state.virtual_placement(5, 0).is_some());
        assert!(state.relative_placement(6, 7).is_none());
    }
    #[test]
    fn new_images_evict_oldest_unplaced_pixels_at_the_byte_quota() {
        let limits = crate::GraphicsLimits {
            image_bytes: 4,
            retained_bytes: 8,
            animation_bytes: 4,
            ..crate::GraphicsLimits::default()
        };
        let budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let mut state = KittyState::new(budget.clone());
        state.feed("a=t,i=81,f=32,s=1,v=1;AQID/w==");
        let oldest = std::sync::Arc::downgrade(&state.image(81).unwrap().rgba);
        state.feed("a=t,i=82,f=32,s=1,v=1;CQgH/w==");
        let younger = std::sync::Arc::downgrade(&state.image(82).unwrap().rgba);
        assert_eq!(budget.usage().0, 8);
        state.feed("a=t,i=83,f=32,s=1,v=1;BQYH/w==");
        assert_eq!(
            state
                .image(83)
                .expect("new root admitted by eviction")
                .rgba
                .as_slice(),
            &[5, 6, 7, 255]
        );
        assert!(state.image(81).is_none());
        assert!(oldest.upgrade().is_none());
        assert!(state.image(82).is_some());
        assert!(younger.upgrade().is_some());
        assert_eq!(budget.usage().0, 8);
    }

    #[test]
    fn retained_snapshots_stay_charged_during_quota_eviction() {
        let limits = crate::GraphicsLimits {
            image_bytes: 4,
            retained_bytes: 8,
            animation_bytes: 4,
            ..crate::GraphicsLimits::default()
        };
        let budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let mut state = KittyState::new(budget.clone());
        state.feed("a=t,i=81,f=32,s=1,v=1;AQID/w==");
        let held = state.image(81).unwrap().clone();
        state.feed("a=t,i=82,f=32,s=1,v=1;CQgH/w==");
        let releasable = std::sync::Arc::downgrade(&state.image(82).unwrap().rgba);
        state.feed("a=t,i=83,f=32,s=1,v=1;BQYH/w==");
        assert_eq!(
            state
                .image(83)
                .expect("reclaim the unpinned image")
                .rgba
                .as_slice(),
            &[5, 6, 7, 255]
        );
        assert!(releasable.upgrade().is_none());
        assert_eq!(held.rgba.as_slice(), &[1, 2, 3, 255]);
        assert_eq!(budget.usage().0, 8);
        drop(held);
        assert!(budget.usage().0 <= 8);
    }

    #[test]
    fn invalid_new_image_does_not_evict_valid_pixels() {
        let limits = crate::GraphicsLimits {
            image_bytes: 4,
            retained_bytes: 4,
            animation_bytes: 4,
            ..crate::GraphicsLimits::default()
        };
        let budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let mut state = KittyState::new(budget.clone());
        state.feed("a=t,i=81,f=32,s=1,v=1;AQID/w==");
        let root = std::sync::Arc::downgrade(&state.image(81).unwrap().rgba);
        for command in ["a=t,i=82,f=32,s=1,v=1;AQID", "a=t,i=82,f=100;AQID/w=="] {
            state.feed(command);
            assert!(state.image(82).is_none());
            assert_eq!(state.image(81).unwrap().rgba.as_slice(), &[1, 2, 3, 255]);
            assert!(root.upgrade().is_some());
            assert_eq!(budget.usage().0, 4);
        }
    }

    #[test]
    fn insufficient_unpinned_quota_preserves_roots_and_snapshots() {
        let budget = crate::GraphicsBudget::isolated(crate::GraphicsLimits {
            image_bytes: 4,
            retained_bytes: 8,
            animation_bytes: 4,
            ..crate::GraphicsLimits::default()
        })
        .unwrap();
        let mut state = KittyState::new(budget.clone());
        state.feed("a=t,i=81,f=32,s=1,v=1;AQID/w==");
        state.feed("a=t,i=82,f=32,s=1,v=1;CQgH/w==");
        let first = state.image(81).unwrap().clone();
        let second = state.image(82).unwrap().clone();
        state.feed("a=t,i=83,f=32,s=1,v=1;BQYH/w==");
        assert!(state.image(83).is_none());
        assert_eq!(
            state.image(81).unwrap().rgba.as_slice(),
            first.rgba.as_slice()
        );
        assert_eq!(
            state.image(82).unwrap().rgba.as_slice(),
            second.rgba.as_slice()
        );
        assert_eq!(budget.usage().0, 8);
    }

    #[test]
    fn quota_eviction_releases_animation_allocations_with_the_oldest_root() {
        let budget = crate::GraphicsBudget::isolated(crate::GraphicsLimits {
            image_bytes: 4,
            retained_bytes: 12,
            animation_bytes: 8,
            ..crate::GraphicsLimits::default()
        })
        .unwrap();
        let mut state = KittyState::new(budget.clone());
        state.feed("a=t,i=81,f=32,s=1,v=1;AQID/w==");
        state.feed("a=f,i=81,f=32,s=1,v=1,z=37;CQgH/w==");
        assert_eq!(state.frames(81).len(), 1);
        let root = std::sync::Arc::downgrade(&state.image(81).unwrap().rgba);
        let frame = std::sync::Arc::downgrade(&state.frames(81)[0].img.rgba);
        state.feed("a=t,i=82,f=32,s=1,v=1;AQID/w==");
        assert_eq!(budget.usage().0, 12);
        state.feed("a=t,i=83,f=32,s=1,v=1;BQYH/w==");
        assert!(state.image(81).is_none());
        assert!(state.frames(81).is_empty());
        assert!(root.upgrade().is_none() && frame.upgrade().is_none());
        assert!(state.image(82).is_some());
        assert_eq!(state.image(83).unwrap().rgba.as_slice(), &[5, 6, 7, 255]);
        assert_eq!(budget.usage().0, 8);
    }

    #[test]
    fn quota_eviction_cancels_only_the_victims_partial_frame() {
        let budget = crate::GraphicsBudget::isolated(crate::GraphicsLimits {
            image_bytes: 4,
            retained_bytes: 8,
            animation_bytes: 4,
            ..crate::GraphicsLimits::default()
        })
        .unwrap();
        let mut state = KittyState::new(budget);
        state.feed("a=t,i=81,f=32,s=1,v=1;AQID/w==");
        state.feed("a=t,i=82,f=32,s=1,v=1;CQgH/w==");
        state.feed("a=f,i=81,f=32,s=1,v=1,m=1;AQID");
        state.feed("a=t,i=84,f=32,s=1,v=1,m=1;CQgH");
        state.feed("a=q,i=99,f=32,s=1,v=1,m=1;AQID");
        assert!(state.frame_in_flight.is_some());
        state.feed("a=t,i=83,f=32,s=1,v=1;BQYH/w==");
        assert!(state.image(81).is_none());
        assert!(state.image(83).is_some());
        assert!(state.frame_in_flight.is_none());
        assert!(state.in_flight.contains_key(&84));
        assert!(state.query_in_flight.is_some());
        assert!(matches!(
            state.feed("m=0;/w=="),
            KittyOut::Query(QueryReply {
                id: 99,
                status: QueryStatus::Ok,
            })
        ));
        state.feed("i=84,m=0;/w==");
        assert_eq!(state.image(84).unwrap().rgba.as_slice(), &[9, 8, 7, 255]);
        assert!(state.in_flight.is_empty() && state.query_in_flight.is_none());
    }

    #[test]
    fn retransmission_reuses_the_released_root_quota() {
        let limits = crate::GraphicsLimits {
            image_bytes: 4,
            retained_bytes: 4,
            animation_bytes: 4,
            ..crate::GraphicsLimits::default()
        };
        let budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let mut state = KittyState::new(budget.clone());
        state.feed("a=t,i=21,f=32,s=1,v=1;AQID/w==");
        let old = std::sync::Arc::downgrade(&state.image(21).unwrap().rgba);
        assert_eq!(budget.usage().0, 4);
        state.feed("a=t,i=21,f=32,s=1,v=1;BQYH/w==");
        assert_eq!(state.image(21).unwrap().rgba.as_slice(), &[5, 6, 7, 255]);
        assert!(old.upgrade().is_none());
        assert_eq!(budget.usage().0, 4);
    }

    #[test]
    fn chunked_retransmission_retires_old_data_only_when_the_final_chunk_decodes() {
        let mut state = KittyState::default();
        state.feed("a=t,i=22,f=32,s=1,v=1;AQID/w==");
        state.feed("a=p,i=22,p=1,U=1,c=1,r=1");
        state.feed("a=p,i=22,p=2,P=22,Q=1,H=1,V=1");
        state.feed("a=f,i=22,f=32,s=1,v=1,z=37;AQID/w==");
        state.feed("a=a,i=22,s=3");
        let root = std::sync::Arc::downgrade(&state.image(22).unwrap().rgba);
        let frame = std::sync::Arc::downgrade(&state.frames(22)[0].img.rgba);
        assert!(
            state
                .retire_retransmission(&Command::parse("a=t,i=22,m=1,f=32,s=1,v=1;BQYH").unwrap())
                .is_none(),
            "the first chunk plans no retirement"
        );
        state.feed("a=t,i=22,m=1,f=32,s=1,v=1;BQYH");
        assert_eq!(state.image(22).unwrap().rgba.as_slice(), &[1, 2, 3, 255]);
        assert!(state.virtual_placement(22, 1).is_some());
        assert!(state.relative_placement(22, 2).is_some());
        assert_eq!(state.frames(22).len(), 1);
        assert!(state.animation(22).is_some());
        assert!(root.upgrade().is_some());
        assert!(frame.upgrade().is_some());
        assert_eq!(state.in_flight_len_for_test(), 1);

        let last = Command::parse("m=0;/w==").unwrap();
        assert!(state.retire_retransmission(&last).is_none());
        let result = state.feed_command(last);
        assert!(matches!(result.completion, CommandCompletion::Partial));
        let retired = state
            .take_completed_retirement()
            .expect("a decoded replacement reports its retirement");
        assert!(matches!(
            retired.target,
            DeleteTarget::Image {
                id: 22,
                placement_id: None
            }
        ));
        assert!(state.take_completed_retirement().is_none());
        let pending = state.take_pending_transmit().expect("pending transmit");
        state.complete_transmit(pending);
        assert_eq!(state.image(22).unwrap().rgba.as_slice(), &[5, 6, 7, 255]);
        assert_eq!(state.in_flight_len_for_test(), 0);
        assert!(state.virtual_placement(22, 1).is_none());
        assert!(state.relative_placement(22, 2).is_none());
        assert!(state.frames(22).is_empty());
        assert!(state.animation(22).is_none());
        assert!(root.upgrade().is_none());
        assert!(frame.upgrade().is_none());
    }

    /// #976: a chunked retransmission whose payload fails to decode once the
    /// final chunk arrives is refused, and the stored image, its frames,
    /// animation and placements survive, as for a single-command one.
    #[test]
    fn invalid_chunked_retransmissions_preserve_existing_image_frames_and_placements() {
        for (label, first, last) in [
            (
                "wrong length",
                "a=t,i=63,f=32,s=1,v=1,m=1;AQID",
                "i=63,m=0;AAE=",
            ),
            (
                "not a PNG",
                "a=t,i=63,f=100,m=1;bm90",
                "i=63,m=0;IGFuIGltYWdl",
            ),
            (
                "invalid base64",
                "a=t,i=63,f=32,s=1,v=1,m=1;AQID",
                "i=63,m=0;!!!",
            ),
            (
                "garbage then empty terminator",
                "a=t,i=63,f=100,m=1;bm90IGFuIGltYWdl",
                "i=63,m=0;",
            ),
            (
                "anonymous terminator",
                "a=t,i=63,f=32,s=1,v=1,m=1;AQID",
                "m=0;AAE=",
            ),
        ] {
            let mut state = KittyState::default();
            state.feed("a=t,i=63,f=32,s=1,v=1;AQID/w==");
            state.feed("a=p,i=63,p=1,U=1,c=1,r=1");
            state.feed("a=f,i=63,f=32,s=1,v=1,z=37;AQID/w==");
            state.feed("a=a,i=63,s=3");
            state.feed(first);
            let last = Command::parse(last).unwrap();
            assert!(state.retire_retransmission(&last).is_none(), "{label}");
            let result = state.feed_command(last);
            assert!(
                matches!(
                    result.completion,
                    CommandCompletion::Finished(Some(CommandReply {
                        status: CommandStatus::InvalidImage,
                        ..
                    }))
                ),
                "{label}: the refusal is reported"
            );
            assert!(state.take_completed_retirement().is_none(), "{label}");
            assert!(state.take_pending_transmit().is_none(), "{label}");
            assert_eq!(
                state.image(63).expect(label).rgba.as_slice(),
                &[1, 2, 3, 255],
                "{label}: stored image pixels must remain intact"
            );
            assert_eq!(state.frames(63).len(), 1, "{label}: frames must remain");
            assert!(state.animation(63).is_some(), "{label}");
            assert!(state.virtual_placement(63, 1).is_some(), "{label}");
            assert_eq!(state.in_flight_len_for_test(), 0, "{label}");

            // The failed upload leaves no slot behind: a valid retry replaces.
            state.feed("a=t,i=63,f=32,s=1,v=1;BQYH/w==");
            assert_eq!(
                state.image(63).unwrap().rgba.as_slice(),
                &[5, 6, 7, 255],
                "{label}"
            );
            assert!(state.virtual_placement(63, 1).is_none(), "{label}");
            assert!(state.frames(63).is_empty(), "{label}");
        }
    }

    /// Both images coexist until the replacement decodes, so a replacement
    /// that cannot be charged alongside the stored one is refused and the
    /// stored image is kept.
    #[test]
    fn chunked_retransmission_is_refused_when_both_images_cannot_be_charged() {
        let limits = crate::GraphicsLimits {
            image_bytes: 64,
            retained_bytes: 64,
            animation_bytes: 64,
            transient_cpu_bytes: 512,
            process_cpu_bytes: 512,
            ..crate::GraphicsLimits::default()
        };
        let budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let other = budget.terminal_scope();
        let mut state = KittyState::new(budget.clone());
        let zero_64 = "AAAA".repeat(21) + "AA==";
        let ones_64 = "////".repeat(21) + "/w==";
        state.feed(&format!("a=t,i=46,f=32,s=4,v=4;{zero_64}"));
        state.feed("a=p,i=46,p=1,U=1,c=1,r=1");
        state.feed(&format!("a=t,i=46,f=32,s=4,v=4,m=1;{ones_64}"));
        // The stored 64 bytes stay charged while the upload is buffered. With
        // fewer than 64 bytes of process memory left, the replacement cannot
        // decode beside them.
        let free = limits.process_cpu_bytes - budget.usage().0;
        let held = other.reserve_transient_cpu(free - 63).unwrap();
        let result = state.feed_command(Command::parse("m=0;").unwrap());
        assert!(matches!(
            result.completion,
            CommandCompletion::Finished(Some(CommandReply {
                status: CommandStatus::NoSpace,
                ..
            }))
        ));
        assert!(state.take_completed_retirement().is_none());
        assert_eq!(state.image(46).unwrap().rgba.as_slice(), &[0; 64]);
        assert!(state.virtual_placement(46, 1).is_some());
        assert_eq!(budget.usage(), (64 + held.bytes(), 64, 0, 0));
        assert_eq!(budget.transient_usage().0, 0);
        assert_eq!(budget.in_flight_usage(), (0, 0));
        drop(held);

        // With room for both, the same upload replaces the stored image and
        // the old pixels' charge is released.
        state.feed(&format!("a=t,i=46,f=32,s=4,v=4,m=1;{ones_64}"));
        state.feed("m=0;");
        assert_eq!(state.image(46).unwrap().rgba.as_slice(), &[255; 64]);
        assert!(state.virtual_placement(46, 1).is_none());
        assert_eq!(budget.usage().0, 64);
        assert_eq!(budget.transient_usage().0, 0);
        assert_eq!(budget.in_flight_usage(), (0, 0));
    }

    #[test]
    fn retransmission_with_a_retained_pixel_snapshot_refuses_without_faking_release() {
        let limits = crate::GraphicsLimits {
            image_bytes: 4,
            retained_bytes: 4,
            animation_bytes: 4,
            ..crate::GraphicsLimits::default()
        };
        let budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let mut state = KittyState::new(budget.clone());
        state.feed("a=t,i=23,f=32,s=1,v=1;AQID/w==");
        let pixels = state.image(23).unwrap().rgba.clone();
        state.feed("a=t,i=23,f=32,s=1,v=1;BQYH/w==");
        assert!(state.image(23).is_none());
        assert_eq!(pixels.as_slice(), &[1, 2, 3, 255]);
        assert_eq!(budget.usage().0, 4);
        drop(pixels);
        assert_eq!(budget.usage().0, 0);
        state.feed("a=t,i=23,f=32,s=1,v=1;BQYH/w==");
        assert_eq!(state.image(23).unwrap().rgba.as_slice(), &[5, 6, 7, 255]);
    }

    #[test]
    fn self_composition_drops_its_source_handle_before_destination_admission() {
        let limits = crate::GraphicsLimits {
            image_bytes: 8,
            retained_bytes: 12,
            animation_bytes: 8,
            ..crate::GraphicsLimits::default()
        };
        let budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let mut state = KittyState::new(budget.clone());
        state.feed("a=t,i=26,f=32,s=2,v=1;/wAA/wAA//8=");
        let pointer = state.image(26).unwrap().rgba.as_ptr();
        assert_eq!(budget.usage().0, 8);
        let result = state.feed("a=c,i=26,r=1,c=1,w=1,h=1,X=1,x=0,C=1");
        assert!(matches!(result, KittyOut::Animate { id: 26 }));
        assert_eq!(
            state.image(26).unwrap().rgba.as_slice(),
            &[0, 0, 255, 255, 0, 0, 255, 255]
        );
        assert_eq!(state.image(26).unwrap().rgba.as_ptr(), pointer);
        assert_eq!(budget.usage().0, 8);
    }

    #[test]
    fn single_command_retransmission_predecodes_once_and_skips_invalid_payload() {
        let mut state = KittyState::default();
        state.feed("a=t,i=41,f=32,s=1,v=1;AQID/w==");
        assert_eq!(state.image(41).unwrap().rgba.as_slice(), &[1, 2, 3, 255]);

        // Invalid payload must not retire the existing image or populate cache.
        state.feed("a=t,i=41,f=32,s=1,v=1;AQI=");
        assert_eq!(state.image(41).unwrap().rgba.as_slice(), &[1, 2, 3, 255]);
        assert!(state.predecoded_retransmission.is_none());

        // Valid single-command retransmission caches its decoded ImageData and
        // hands the exact allocation straight into PendingTransmit.
        let cmd = Command::parse("a=t,i=41,f=32,s=1,v=1;BQYH/w==").unwrap();
        assert!(state.retire_retransmission(&cmd).is_some());
        let predecoded_key = state
            .predecoded_retransmission
            .as_ref()
            .filter(|(id, _)| *id == 41)
            .expect("single-command retransmission must stash predecoded image")
            .1
            .allocation_key();
        let res = state.feed_command(cmd);
        assert!(matches!(res.completion, CommandCompletion::Partial));
        let pending = state.take_pending_transmit().expect("pending transmit");
        assert_eq!(pending.img.allocation_key(), predecoded_key);
        let done = state.complete_transmit(pending);
        assert!(matches!(done.completion, CommandCompletion::Finished(_)));
        assert!(state.predecoded_retransmission.is_none());
        assert_eq!(state.image(41).unwrap().rgba.as_slice(), &[5, 6, 7, 255]);
    }

    #[test]
    fn retransmission_does_not_retire_when_transient_cpu_is_exhausted() {
        let limits = crate::GraphicsLimits {
            image_bytes: 64,
            retained_bytes: 128,
            animation_bytes: 64,
            transient_cpu_bytes: 128,
            process_cpu_bytes: 256,
            ..crate::GraphicsLimits::default()
        };
        let budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let mut state = KittyState::new(budget.clone());
        state.feed("a=t,i=42,f=32,s=1,v=1;AQID/w==");
        assert_eq!(state.image(42).unwrap().rgba.as_slice(), &[1, 2, 3, 255]);

        let _held = budget.reserve_transient_cpu(128).unwrap();
        assert!(
            state
                .retire_retransmission(&Command::parse("a=t,i=42,f=32,s=1,v=1;BQYH/w==").unwrap())
                .is_none()
        );
        state.feed("a=t,i=42,f=32,s=1,v=1;BQYH/w==");
        assert_eq!(
            state.image(42).unwrap().rgba.as_slice(),
            &[1, 2, 3, 255],
            "exhausted transient budget must not retire old image"
        );
    }

    #[test]
    fn retransmission_respects_cross_terminal_process_cpu_pressure() {
        // Other terminals hold 192 of 200 bytes while term1 holds 4; freeing
        // term1's 4 bytes still cannot fit an 8-byte replacement (9-byte cap).
        let limits = crate::GraphicsLimits {
            image_bytes: 128,
            retained_bytes: 128,
            animation_bytes: 128,
            transient_cpu_bytes: 192,
            process_cpu_bytes: 200,
            ..crate::GraphicsLimits::default()
        };
        let term1_budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let term2_budget = term1_budget.terminal_scope();
        let term3_budget = term1_budget.terminal_scope();
        let mut state1 = KittyState::new(term1_budget);
        state1.feed("a=t,i=43,f=32,s=1,v=1;AQID/w==");
        let _other2 = term2_budget.reserve_image_cpu(128).unwrap();
        let _other3 = term3_budget.reserve_image_cpu(64).unwrap();
        assert!(
            state1
                .retire_retransmission(
                    &Command::parse("a=t,i=43,f=32,s=2,v=1;BQYH/wgJCv8=").unwrap()
                )
                .is_none()
        );
        state1.feed("a=t,i=43,f=32,s=2,v=1;BQYH/wgJCv8=");
        assert_eq!(
            state1.image(43).unwrap().rgba.as_slice(),
            &[1, 2, 3, 255],
            "cross-terminal process CPU pressure must not evict term1's image"
        );

        // Under process pressure (`process_cpu_bytes: 200`, 64-byte stored image,
        // 30 bytes held elsewhere), a corrupt replacement `f=100;AAAA` whose decode
        // scratch exceeds available process memory must be refused WITHOUT deleting
        // the existing image or its placements.
        let pressure_budget = crate::GraphicsBudget::isolated(limits).unwrap();
        let other_term = pressure_budget.terminal_scope();
        let mut pressure = KittyState::new(pressure_budget);
        let zero_64 = "AAAA".repeat(21) + "AA==";
        let ones_64 = "////".repeat(21) + "/w==";
        pressure.feed(&format!("a=t,i=44,f=32,s=4,v=4;{zero_64}"));
        pressure.feed("a=p,i=44,p=1,U=1,c=1,r=1");
        assert_eq!(pressure.image(44).unwrap().byte_len(), 64);
        let _held_elsewhere = other_term.reserve_image_cpu(30).unwrap();
        let corrupt = Command::parse("a=t,i=44,f=100;AAAA").unwrap();
        assert!(pressure.retire_retransmission(&corrupt).is_none());
        pressure.feed("a=t,i=44,f=100;AAAA");
        assert_eq!(pressure.image(44).unwrap().rgba.as_slice(), &[0; 64]);
        assert!(pressure.virtual_placement(44, 1).is_some());

        // Under a tight per-terminal `retained_bytes` quota (`64`) with room in
        // `process_cpu_bytes` (`256`), predecoding in `query_scope` still lets a
        // valid 64-byte single-command replacement retire and succeed.
        let tight_limits = crate::GraphicsLimits {
            image_bytes: 64,
            retained_bytes: 64,
            animation_bytes: 64,
            transient_cpu_bytes: 192,
            process_cpu_bytes: 256,
            ..crate::GraphicsLimits::default()
        };
        let solo_budget = crate::GraphicsBudget::isolated(tight_limits).unwrap();
        let mut solo = KittyState::new(solo_budget);
        solo.feed(&format!("a=t,i=45,f=32,s=4,v=4;{zero_64}"));
        assert_eq!(solo.image(45).unwrap().byte_len(), 64);
        solo.feed(&format!("a=t,i=45,f=32,s=4,v=4;{ones_64}"));
        assert_eq!(solo.image(45).unwrap().rgba.as_slice(), &[255; 64]);
    }
    #[test]
    fn retransmission_preserves_other_partial_uploads_and_cancels_its_partial_frame() {
        let mut state = KittyState::default();
        state.feed("a=t,i=61,f=32,s=1,v=1;AQID/w==");
        state.feed("a=f,i=61,f=32,s=1,v=1,m=1;AQID");
        for id in 70..77 {
            state.feed(&format!("a=t,i={id},f=32,s=1,v=1,m=1;"));
        }
        assert!(state.frame_in_flight.is_some());
        assert_eq!(state.in_flight.len(), 7);
        state.feed("a=t,i=61,f=32,s=1,v=1,m=1;BQYH");
        assert_eq!(state.image(61).unwrap().rgba.as_slice(), &[1, 2, 3, 255]);
        assert!(state.frame_in_flight.is_none());
        assert_eq!(state.in_flight.len(), 8);
        state.feed("i=61,m=0;/w==");
        assert_eq!(state.image(61).unwrap().rgba.as_slice(), &[5, 6, 7, 255]);
        for id in 70..77 {
            state.feed(&format!("i={id},m=0;CQgH/w=="));
            assert_eq!(state.image(id).unwrap().rgba.as_slice(), &[9, 8, 7, 255]);
        }
        assert!(state.in_flight.is_empty());
    }

    #[test]
    fn png_replacement_ignores_dimensions_and_retires_existing_state() {
        use image::ImageEncoder;
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[5, 6, 7, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        let encoded = base64::engine::general_purpose::STANDARD.encode(png);
        let mut state = KittyState::default();
        state.feed("a=T,i=1,f=32,s=1,v=1;AQID/w==");
        state.feed("a=p,i=1,p=1,U=1,c=1,r=1");
        state.feed("a=f,i=1,f=32,s=1,v=1,z=37;AQID/w==");
        state.feed("a=a,i=1,s=3");
        state.feed("a=f,i=1,f=32,s=1,v=1,m=1;AQID");
        let body = format!("a=t,i=1,f=100,s=8193;{encoded}");
        let deletion = state.retire_retransmission(&Command::parse(&body).unwrap());
        state.feed(&body);
        assert_eq!(state.image(1).unwrap().rgba.as_slice(), &[5, 6, 7, 255]);
        assert!(deletion.is_some(), "PNG replacement must emit retirement");
        assert!(state.frames(1).is_empty());
        assert!(state.animation(1).is_none());
        assert!(state.virtual_placement(1, 1).is_none());
        assert!(state.frame_in_flight.is_none());
    }

    #[test]
    fn oversized_replacement_dimensions_preserve_existing_pixels() {
        let mut state = KittyState::default();
        state.feed("a=t,i=63,f=32,s=1,v=1;AQID/w==");
        state.feed("a=t,i=63,f=32,s=8193,v=1,m=1;BQYH");
        assert_eq!(state.image(63).unwrap().rgba.as_slice(), &[1, 2, 3, 255]);
        state.feed("i=63,m=0;/w==");
        assert_eq!(state.image(63).unwrap().rgba.as_slice(), &[1, 2, 3, 255]);
    }

    #[test]
    fn invalid_retransmissions_preserve_existing_image_frames_and_placements() {
        let seed = |id: u32| {
            let mut state = KittyState::default();
            state.feed(&format!("a=t,i={id},f=32,s=1,v=1;AQID/w=="));
            state.feed(&format!("a=p,i={id},p=1,U=1,c=1,r=1"));
            state.feed(&format!("a=f,i={id},f=32,s=1,v=1,z=37;AQID/w=="));
            state.feed(&format!("a=a,i={id},s=3"));
            state
        };

        for (label, body) in [
            ("short f=32 payload", "a=t,i=64,f=32,s=1,v=1;AAAA"),
            ("corrupt f=100 PNG", "a=t,i=64,f=100;AAAA"),
            ("unknown format f=99", "a=t,i=64,f=99,s=1,v=1;AQID/w=="),
            (
                "unsupported medium t=f",
                "a=t,i=64,t=f,f=32,s=1,v=1;AQID/w==",
            ),
            ("corrupt zlib o=z", "a=t,i=64,f=32,s=1,v=1,o=z;AAAA"),
            ("invalid base64", "a=t,i=64,f=32,s=1,v=1;!!!"),
            (
                "chunk-1 unknown format f=99",
                "a=t,i=64,m=1,f=99,s=1,v=1;AQID",
            ),
            (
                "chunk-1 unsupported medium t=f",
                "a=t,i=64,m=1,t=f,f=32,s=1,v=1;AQID",
            ),
            ("chunk-1 missing dimensions", "a=t,i=64,m=1,f=32;AQID"),
            ("chunk-1 zero width", "a=t,i=64,m=1,f=32,s=0,v=1;AQID"),
        ] {
            let mut state = seed(64);
            assert!(
                state
                    .retire_retransmission(&Command::parse(body).unwrap())
                    .is_none(),
                "{label}: invalid retransmission must not plan retirement"
            );
            state.feed(body);
            assert_eq!(
                state.image(64).expect(label).rgba.as_slice(),
                &[1, 2, 3, 255],
                "{label}: stored image pixels must remain intact"
            );
            assert_eq!(state.frames(64).len(), 1, "{label}: frames must remain");
            assert!(
                state.animation(64).is_some(),
                "{label}: animation must remain"
            );
            assert!(
                state.virtual_placement(64, 1).is_some(),
                "{label}: virtual placement must remain"
            );
        }
    }
}
