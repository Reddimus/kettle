//! Registry of decoded images placed in a terminal, anchored to an absolute
//! grid line (history-aware) so they scroll with the text.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

pub use kettle_vt::kitty::{AnimationState, current_frame};
use kettle_vt::kitty::{PlacementKey, relative_deletion_closure};
pub use kettle_vt::{ImageData, ImageRefusal, PixelBuffer, Placed, PlacementParams};

/// Pixel-space sub-rectangle sampled by one image placement. The renderer
/// validates it against the referenced image before producing UV coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageSourceRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// The top cut, retained height and bottom cut in the same units.
/// A zero cut identifies an untouched edge at any scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageSourceCrop {
    pub top: f64,
    pub height: f64,
    pub bottom: f64,
}

impl ImageSourceCrop {
    pub(crate) fn full_height(self) -> f64 {
        self.top + self.height + self.bottom
    }

    /// The retained top and height as fractions of the original source.
    pub fn normalized(self) -> Option<(f64, f64)> {
        let full = self.full_height();
        (full.is_finite() && self.top >= 0.0 && self.height > 0.0 && self.bottom >= 0.0)
            .then_some((self.top / full, self.height / full))
    }
}

/// Pixel-snapping origin and PTY row scale for a raster across pane resizes.
#[derive(Clone, Copy)]
pub struct RasterGrid {
    pub(crate) top: f32,
    pub(crate) cell_height: f32,
    pub(crate) rows: usize,
    pub(crate) pixel_height: u16,
}

#[derive(Clone)]
pub struct Placement<I = ImageData> {
    /// Monotonic document-row id derived from the grid's `history_origin`.
    ///
    /// A capped scrollback ring reuses its relative line numbers, so storing
    /// only `history_size + cursor_line` would eventually attach an old image
    /// to unrelated replacement text.
    pub abs_line: u64,
    pub col: usize,
    pub cell_cols: usize,
    pub cell_rows: usize,
    /// Destination offset within the first cell, in cell units.
    pub x_offset_cells: f64,
    pub y_offset_cells: f64,
    /// Exact painted extent in cell units, including fractional cells.
    pub display_cols: f64,
    pub display_rows: f64,
    pub img: I,
    /// Optional source pixels within `img`; `None` samples the full image.
    pub source_rect: Option<ImageSourceRect>,
    /// Permanent vertical crop within `source_rect` (or the full
    /// image when `source_rect` is `None`).
    pub source_crop: Option<ImageSourceCrop>,
    /// Kitty image id. Anonymous Kitty uploads, Sixel and iTerm2 have none.
    pub id: Option<u32>,
    /// Kitty placement id (`p=`); zero is anonymous.
    pub placement_id: u32,
    /// Paint source pixels one to one, even on a fractional cell grid.
    pub natural_size: bool,
    pub raster_grid: Option<RasterGrid>,
    /// Protocol request for placements that track changes to cell pixel size.
    pub resize_geometry: Option<kettle_vt::PlacementGeometry>,
    /// z-index; images are drawn in ascending z order.
    pub z: i32,
}

pub type Images = Arc<Mutex<Vec<Placement>>>;

/// A placement a frame keeps for a later one without keeping its pixels
/// alive: a strong handle would keep pixels the terminal deleted charged to
/// its budget, out of byte-quota eviction's reach.
pub type WeakPlacement = Placement<(u32, u32, Weak<PixelBuffer>)>;

impl Placement {
    /// Whether this placement uses Kitty graphics, including anonymous uploads.
    pub fn is_kitty(&self) -> bool {
        self.id.is_some() || self.img.kitty_creation_order().is_some()
    }

    pub(crate) fn painted_rows(&self) -> usize {
        // A one-axis Kitty placement can paint below its cursor advance.
        (self.y_offset_cells + self.display_rows).ceil() as usize
    }

    /// Pixel top and height of a natural-size image after a scroll crop.
    pub fn natural_pixel_rows(&self, grid_top: f32, offset: f32) -> (f32, f32) {
        // Rounding a half pixel changes direction across zero. Snap on the
        // original grid, then translate by whole pixels at every scroll depth.
        let reference = self.raster_grid.map_or(grid_top, |grid| grid.top);
        let shift = (grid_top - 0.5).ceil() - (reference - 0.5).ceil();
        let y = reference + offset;
        let height = self
            .source_rect
            .map_or(self.img.height as f32, |rect| rect.height);
        let Some(crop) = self.source_crop else {
            return (y.round() + shift, height);
        };
        let Some((top, span)) = crop.normalized() else {
            return (y, 0.0);
        };
        // Snap the original raster, before applying the fractional cut.
        let cut = height * top as f32;
        ((y - cut).round() + shift + cut, height * span as f32)
    }

    fn reaches_history(&self, oldest: u64, screen_lines: usize) -> bool {
        let skipped = oldest.saturating_sub(self.abs_line);
        // A later Kitty deletion can address cells beyond the painted rows.
        if self.cell_rows.max(self.painted_rows()) as u64 > skipped {
            return true;
        }
        if !self.natural_size || self.is_kitty() {
            return false;
        }
        let fraction = match self.source_crop {
            // The renderer clips a cut bottom edge to the cell boundary.
            Some(crop) if crop.bottom > 0.0 => return false,
            Some(crop) => crop.height / crop.full_height(),
            None => 1.0,
        };
        // The PTY rounds the whole grid to a pixel. At the smallest possible
        // row height, snapping the raster origin can add another half pixel.
        let pixels = f64::from(self.img.height) * fraction;
        let min_cell = self.raster_grid.map_or_else(
            || (pixels / self.display_rows - 0.5 / screen_lines as f64).max(1.0),
            |grid| f64::from(grid.cell_height),
        );
        (skipped as f64 - self.y_offset_cells) * min_cell < pixels + 0.5
    }

    /// Whether the painted rows overlap a viewport in document coordinates.
    pub fn intersects_rows(&self, top: u64, lines: usize) -> bool {
        let rows = self.painted_rows();
        let start = u128::from(self.abs_line);
        let top = u128::from(top);
        rows != 0 && lines != 0 && start < top + lines as u128 && top < start + rows as u128
    }

    /// This placement with a weak handle to its pixels.
    pub fn downgrade(&self) -> WeakPlacement {
        let ImageData {
            width,
            height,
            ref rgba,
        } = self.img;
        self.with_img((width, height, Arc::downgrade(rgba)))
    }
}

impl WeakPlacement {
    pub(crate) fn upgrade(&self) -> Option<Placement> {
        let (width, height, ref rgba) = self.img;
        let rgba = rgba.upgrade()?;
        Some(self.with_img(ImageData {
            width,
            height,
            rgba,
        }))
    }
}

impl<I> Placement<I> {
    fn with_img<J>(&self, img: J) -> Placement<J> {
        Placement {
            abs_line: self.abs_line,
            col: self.col,
            cell_cols: self.cell_cols,
            cell_rows: self.cell_rows,
            x_offset_cells: self.x_offset_cells,
            y_offset_cells: self.y_offset_cells,
            display_cols: self.display_cols,
            display_rows: self.display_rows,
            img,
            source_rect: self.source_rect,
            source_crop: self.source_crop,
            id: self.id,
            placement_id: self.placement_id,
            natural_size: self.natural_size,
            raster_grid: self.raster_grid,
            resize_geometry: self.resize_geometry,
            z: self.z,
        }
    }
}

/// A kitty `U=1` virtual image: stored by id, fit into `cols`×`rows` cells,
/// and drawn wherever Unicode-placeholder cells reference its id.
#[derive(Clone)]
pub struct VirtualEntry {
    pub img: ImageData,
    pub placement_id: u32,
    pub cols: u32,
    pub rows: u32,
    pub z: i32,
}

/// Per-terminal registry of virtual placements, keyed by
/// `(kitty image id, kitty placement id)`.
pub type Virtuals = Arc<Mutex<HashMap<(u32, u32), VirtualEntry>>>;

/// A kitty relative placement: the child image plus its parent reference
/// and `(h, v)` cell offset. Render-time position = the parent's origin
/// offset by `(h, v)` cells.
#[derive(Clone)]
pub struct RelEntry {
    pub img: ImageData,
    pub parent_img: u32,
    pub parent_placement: u32,
    pub h: i32,
    pub v: i32,
    pub z: i32,
    pub params: PlacementParams,
}

/// Per-terminal registry of relative placements, keyed by
/// `(child image id, child placement id)`.
pub type Relatives = Arc<Mutex<HashMap<(u32, u32), RelEntry>>>;

/// Remove every relative placement whose parent is already removed, including
/// transitive descendants. This owns the core registry mutation used by both
/// the live PTY reader and the synchronized graphics replay path.
#[doc(hidden)]
pub fn cascade_removed_relatives(
    relatives: &mut HashMap<(u32, u32), RelEntry>,
    removed_keys: &mut HashSet<PlacementKey>,
    removed_ids: &mut HashSet<u32>,
) {
    let initial_removed = removed_keys.clone();
    let closure = relative_deletion_closure(
        relatives.iter().map(|(&(image_id, placement_id), entry)| {
            (
                PlacementKey {
                    image_id,
                    placement_id,
                },
                PlacementKey {
                    image_id: entry.parent_img,
                    placement_id: entry.parent_placement,
                },
            )
        }),
        removed_keys.iter().copied(),
    );
    let removed_image_ids = closure
        .iter()
        .map(|key| key.image_id)
        .collect::<HashSet<_>>();
    relatives.retain(|&(image_id, placement_id), entry| {
        let key = PlacementKey {
            image_id,
            placement_id,
        };
        let parent_removed = if entry.parent_placement == 0 {
            removed_image_ids.contains(&entry.parent_img)
        } else {
            closure.contains(&PlacementKey {
                image_id: entry.parent_img,
                placement_id: entry.parent_placement,
            })
        };
        // A spatially selected ordinary anonymous placement can share its
        // `(image_id, 0)` key with a relative that did not match the selector.
        // Preserve that collision unless this relative's parent was also
        // removed. Callers already removed directly matched relatives.
        !closure.contains(&key) || (initial_removed.contains(&key) && !parent_removed)
    });
    removed_ids.extend(closure.iter().map(|key| key.image_id));
    *removed_keys = closure;
}

/// The on-screen origin of a relative placement: its parent placement's
/// top-left cell `(min_abs, min_col)` offset by `(h, v)` cells (positive =
/// right / down), clamped to the grid origin. Pure — fully unit tested.
pub fn relative_origin(min_abs: u64, min_col: usize, h: i32, v: i32) -> (u64, usize) {
    let abs = if v < 0 {
        min_abs.saturating_sub(v.unsigned_abs() as u64)
    } else {
        min_abs.saturating_add(v as u64)
    };
    let col = if h < 0 {
        min_col.saturating_sub(h.unsigned_abs() as usize)
    } else {
        min_col.saturating_add(h as usize)
    };
    (abs, col)
}

/// Resolve a parent image's on-screen origin, following a chain of relative
/// placements. `origins` maps an image id to a concrete origin (a real
/// placement or a placeholder's top-left). `rels` maps a relative child
/// image id to its `(parent_img, h, v)`. The walk is bounded by
/// `max_depth`; exceeding it (or a cycle) yields `None` — kitty's
/// `ETOODEEP` (`graphics-protocol.rst` requires depth ≥ 8). Pure.
pub fn resolve_chain(
    parent: u32,
    rels: &HashMap<u32, (u32, i32, i32)>,
    origins: &HashMap<u32, (u64, usize)>,
    max_depth: u32,
) -> Option<(u64, usize)> {
    if let Some(&o) = origins.get(&parent) {
        return Some(o);
    }
    if max_depth == 0 {
        return None;
    }
    let &(grandparent, h, v) = rels.get(&parent)?;
    let base = resolve_chain(grandparent, rels, origins, max_depth - 1)?;
    Some(relative_origin(base.0, base.1, h, v))
}

pub(crate) const MAX_RELATIVE_DEPTH: u32 = 8;

/// A metadata-only snapshot of placement origins and relative parent edges.
#[derive(Default)]
pub(crate) struct RelativeResolver {
    origins: HashMap<PlacementKey, (u64, usize)>,
    parents: HashMap<PlacementKey, (PlacementKey, i32, i32)>,
    defaults: HashMap<u32, u32>,
    relative_defaults: HashMap<u32, u32>,
}

impl RelativeResolver {
    pub(crate) fn new(
        physical: impl IntoIterator<Item = (PlacementKey, (u64, usize))>,
        virtuals: impl IntoIterator<Item = PlacementKey>,
        cells: impl IntoIterator<Item = (u64, usize, kettle_vt::placeholder::ResolvedCell)>,
        relatives: impl IntoIterator<Item = (PlacementKey, PlacementKey, i32, i32)>,
    ) -> Self {
        let mut resolver = Self::default();
        for (key, origin) in physical {
            resolver.note_key(key);
            // Anonymous physical placements can share a key. Keep the first
            // actual origin instead of combining coordinates from two images.
            resolver.origins.entry(key).or_insert(origin);
        }
        let virtuals: HashSet<_> = virtuals.into_iter().collect();
        let mut virtual_defaults: HashMap<u32, u32> = HashMap::new();
        for &key in &virtuals {
            virtual_defaults
                .entry(key.image_id)
                .and_modify(|current| *current = (*current).min(key.placement_id))
                .or_insert(key.placement_id);
        }
        for (abs, col, cell) in cells {
            let placement_id = if cell.placement_id == 0 {
                let Some(&placement) = virtual_defaults.get(&cell.image_id) else {
                    continue;
                };
                placement
            } else {
                cell.placement_id
            };
            let key = PlacementKey {
                image_id: cell.image_id,
                placement_id,
            };
            if virtuals.contains(&key) {
                resolver.note_key(key);
                resolver
                    .origins
                    .entry(key)
                    .and_modify(|origin| {
                        origin.0 = origin.0.min(abs);
                        origin.1 = origin.1.min(col);
                    })
                    .or_insert((abs, col));
            }
        }
        for (key, parent, h, v) in relatives {
            resolver
                .relative_defaults
                .entry(key.image_id)
                .and_modify(|current| *current = (*current).min(key.placement_id))
                .or_insert(key.placement_id);
            resolver.parents.insert(key, (parent, h, v));
        }
        resolver
    }

    fn note_key(&mut self, key: PlacementKey) {
        self.defaults
            .entry(key.image_id)
            .and_modify(|current| *current = (*current).min(key.placement_id))
            .or_insert(key.placement_id);
    }

    pub(crate) fn exceeds_depth(&self, mut parent: PlacementKey, max_depth: u32) -> bool {
        let mut depth = 0;
        loop {
            if parent.placement_id == 0 {
                let Some(&placement_id) = self
                    .defaults
                    .get(&parent.image_id)
                    .or_else(|| self.relative_defaults.get(&parent.image_id))
                else {
                    return false;
                };
                parent.placement_id = placement_id;
            }
            if self.origins.contains_key(&parent) {
                return false;
            }
            let Some(&(grandparent, _, _)) = self.parents.get(&parent) else {
                return false;
            };
            if depth == max_depth {
                return true;
            }
            depth += 1;
            parent = grandparent;
        }
    }

    pub(crate) fn resolve(&self, mut parent: PlacementKey, max_depth: u32) -> Option<(u64, usize)> {
        if parent.placement_id == 0 {
            parent.placement_id = *self
                .defaults
                .get(&parent.image_id)
                .or_else(|| self.relative_defaults.get(&parent.image_id))?;
        }
        if let Some(&origin) = self.origins.get(&parent) {
            return Some(origin);
        }
        if max_depth == 0 {
            return None;
        }
        let &(grandparent, h, v) = self.parents.get(&parent)?;
        let origin = self.resolve(grandparent, max_depth - 1)?;
        Some(relative_origin(origin.0, origin.1, h, v))
    }
}

/// A kitty animation: the full display sequence (`imgs[0]` = base/root
/// frame) with each frame's gap (ms), the control state, and the wall
/// clock the playback timing is measured from.
#[derive(Clone)]
pub struct AnimEntry {
    pub imgs: Vec<ImageData>,
    pub gaps: Vec<i32>,
    pub state: AnimationState,
    /// When the current run or its selected frame started.
    pub started: Instant,
}

impl AnimEntry {
    /// The image to draw right now per the playback clock, or `None` if the
    /// entry has no frames. A well-formed entry always has `imgs[0]` (the
    /// root frame), but the frame list is assembled from untrusted PTY
    /// control sequences, so a malformed kitty animation can register an
    /// entry with an empty `imgs`. Returning `None` then lets the caller skip
    /// the swap and keep the placement's existing image instead of panicking
    /// at render time.
    pub fn current(&self) -> Option<&ImageData> {
        if self.imgs.is_empty() {
            return None;
        }
        let i = current_frame(&self.gaps, &self.state, self.started.elapsed().as_millis());
        Some(&self.imgs[i.min(self.imgs.len() - 1)])
    }
}

/// Per-terminal registry of kitty animations, keyed by image id.
pub type Animations = Arc<Mutex<HashMap<u32, AnimEntry>>>;

/// Drop placements that have scrolled far above the retained history.
pub fn prune(images: &Images, oldest_abs: u64) {
    // Without a grid size, allow the full rounding error in each row.
    prune_and_report_non_empty(images, oldest_abs, 1);
}

/// Drop placements that have scrolled far above the retained history and report
/// whether any placements remain (conservative `true` if the lock is poisoned).
pub(crate) fn prune_and_report_non_empty(
    images: &Images,
    oldest_abs: u64,
    screen_lines: usize,
) -> bool {
    if let Ok(mut v) = images.lock() {
        v.retain(|p| p.reaches_history(oldest_abs, screen_lines));
        let limit = kettle_vt::GraphicsLimits::default().placements;
        if v.len() > limit {
            let drop = v.len() - limit;
            v.drain(0..drop);
        }
        !v.is_empty()
    } else {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AnimEntry, AnimationState, ImageData, Placement, PlacementParams, RelEntry,
        cascade_removed_relatives, prune, relative_origin, resolve_chain,
    };
    use kettle_vt::kitty::PlacementKey;
    use std::collections::{HashMap, HashSet};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    fn px(n: u32) -> ImageData {
        // A 1×1 opaque pixel; the colour channel encodes which frame it is
        // so equality below is meaningful.
        ImageData::new(1, 1, vec![n as u8, 0, 0, 255]).expect("test pixel")
    }

    #[test]
    fn current_returns_a_frame_for_a_well_formed_entry() {
        let e = AnimEntry {
            imgs: vec![px(1), px(2)],
            gaps: vec![0, 0],
            state: AnimationState::default(),
            started: Instant::now(),
        };
        // Stopped at the default `current = 1` → root frame (index 0).
        assert_eq!(e.current().map(|i| i.rgba[0]), Some(1));
    }

    #[test]
    fn current_is_none_for_an_empty_frame_list() {
        // A malformed kitty animation could register an entry with no
        // frames. `current` must return `None` instead of panicking, so the
        // caller keeps the placement's existing image.
        let e = AnimEntry {
            imgs: Vec::new(),
            gaps: Vec::new(),
            state: AnimationState::default(),
            started: Instant::now(),
        };
        assert!(e.current().is_none());
    }

    #[test]
    fn relative_origin_offsets_and_clamps() {
        // Parent top-left at (abs 10, col 4); +3 right, -2 up.
        assert_eq!(relative_origin(10, 4, 3, -2), (8, 7));
        // No offset → parent origin.
        assert_eq!(relative_origin(10, 4, 0, 0), (10, 4));
        // Negative past the origin clamps to 0 (no wrap/underflow).
        assert_eq!(relative_origin(1, 1, -9, -9), (0, 0));
    }

    #[test]
    fn cascade_preserves_a_relative_that_only_collides_with_a_seed_key() {
        let key = |image_id, placement_id| PlacementKey {
            image_id,
            placement_id,
        };
        let relative = |parent_img, parent_placement| RelEntry {
            img: px(1),
            parent_img,
            parent_placement,
            h: 0,
            v: 0,
            z: 0,
            params: PlacementParams::default(),
        };
        let mut relatives = HashMap::from([
            ((5, 0), relative(99, 4)),
            ((6, 1), relative(5, 0)),
            ((7, 0), relative(8, 1)),
        ]);
        let mut removed_keys = HashSet::from([key(5, 0), key(7, 0), key(8, 1)]);
        let mut removed_ids = HashSet::from([5, 7, 8]);

        cascade_removed_relatives(&mut relatives, &mut removed_keys, &mut removed_ids);

        assert!(relatives.contains_key(&(5, 0)));
        assert!(!relatives.contains_key(&(6, 1)));
        assert!(!relatives.contains_key(&(7, 0)));
        assert_eq!(
            removed_keys,
            HashSet::from([key(5, 0), key(6, 1), key(7, 0), key(8, 1)])
        );
    }

    fn relative_key(image_id: u32, placement_id: u32) -> PlacementKey {
        PlacementKey {
            image_id,
            placement_id,
        }
    }

    #[test]
    fn keyed_relative_origins_keep_virtual_prototypes_separate() {
        let cell = |placement_id| kettle_vt::placeholder::ResolvedCell {
            image_id: 1,
            placement_id,
            row: 0,
            col: 0,
        };
        let resolver = super::RelativeResolver::new(
            [],
            [relative_key(1, 2), relative_key(1, 7)],
            [
                (100, 9, cell(0)),
                (50, 4, cell(7)),
                (1, 1, cell(99)),
                (120, 3, cell(2)),
            ],
            [],
        );
        assert_eq!(resolver.resolve(relative_key(1, 2), 8), Some((100, 3)));
        assert_eq!(resolver.resolve(relative_key(1, 7), 8), Some((50, 4)));
        assert_eq!(resolver.resolve(relative_key(1, 99), 8), None);
        assert_eq!(resolver.resolve(relative_key(1, 0), 8), Some((100, 3)));
        let hidden = super::RelativeResolver::new(
            [(relative_key(1, 2), (20, 9))],
            [relative_key(1, 0)],
            [],
            [],
        );
        assert_eq!(hidden.resolve(relative_key(1, 0), 8), Some((20, 9)));
        assert_eq!(hidden.resolve(relative_key(1, 1), 8), None);
    }

    #[test]
    fn keyed_relative_chains_select_a_specific_placement_and_stable_defaults() {
        let resolver = super::RelativeResolver::new(
            [
                (relative_key(1, 1), (20, 9)),
                (relative_key(1, 2), (100, 10)),
            ],
            [],
            [],
            [
                (relative_key(2, 5), relative_key(1, 2), 1, 1),
                (relative_key(2, 6), relative_key(1, 1), 5, 0),
                (relative_key(1, 3), relative_key(1, 0), 1, 0),
            ],
        );
        assert_eq!(resolver.resolve(relative_key(2, 5), 8), Some((101, 11)));
        assert_eq!(resolver.resolve(relative_key(2, 6), 8), Some((20, 14)));
        assert_eq!(resolver.resolve(relative_key(2, 0), 8), Some((101, 11)));
        assert_eq!(resolver.resolve(relative_key(2, 99), 8), None);
        assert_eq!(resolver.resolve(relative_key(1, 3), 8), Some((20, 10)));
    }

    #[test]
    fn keyed_relative_walk_retains_the_depth_limit_and_clamps_offsets() {
        let edges = (2..=10).map(|id| (relative_key(id, 1), relative_key(id - 1, 1), 0, 0));
        let resolver = super::RelativeResolver::new([(relative_key(1, 1), (1, 1))], [], [], edges);
        assert_eq!(resolver.resolve(relative_key(9, 1), 8), Some((1, 1)));
        assert_eq!(resolver.resolve(relative_key(10, 1), 8), None);
        let cycle = super::RelativeResolver::new(
            [],
            [],
            [],
            [
                (relative_key(2, 1), relative_key(3, 1), 0, 0),
                (relative_key(3, 1), relative_key(2, 1), 0, 0),
            ],
        );
        assert_eq!(cycle.resolve(relative_key(2, 1), 8), None);
        let negative = super::RelativeResolver::new(
            [(relative_key(1, 1), (1, 1))],
            [],
            [],
            [(relative_key(2, 1), relative_key(1, 1), -9, -9)],
        );
        assert_eq!(negative.resolve(relative_key(2, 1), 8), Some((0, 0)));
    }

    #[test]
    fn resolve_chain_walks_and_bounds_depth() {
        // Image 1 has a concrete origin (a real/placeholder placement).
        let origins = HashMap::from([(1u32, (100u64, 10usize))]);
        // 2 → relative to 1 (+1,+1); 3 → relative to 2 (+2,0).
        let rels = HashMap::from([(2u32, (1u32, 1, 1)), (3u32, (2u32, 2, 0))]);
        // Direct concrete parent.
        assert_eq!(resolve_chain(1, &rels, &origins, 8), Some((100, 10)));
        // One hop: 2's origin = 1's origin + (1,1).
        assert_eq!(resolve_chain(2, &rels, &origins, 8), Some((101, 11)));
        // Two hops: 3 → 2 → 1.  (101,11) + (0,2) = (101,13).
        assert_eq!(resolve_chain(3, &rels, &origins, 8), Some((101, 13)));
        // Unknown parent with no chain → None.
        assert_eq!(resolve_chain(9, &rels, &origins, 8), None);

        // A 9-link chain exceeds max_depth 8 → None (ETOODEEP); a cycle
        // is likewise bounded, not infinite.
        let mut deep = HashMap::new();
        for i in 2u32..=10 {
            deep.insert(i, (i - 1, 0, 0));
        }
        assert_eq!(resolve_chain(10, &deep, &origins, 8), None);
        let cyc = HashMap::from([(5u32, (6u32, 0, 0)), (6u32, (5u32, 0, 0))]);
        assert_eq!(resolve_chain(5, &cyc, &origins, 8), None);
    }

    #[test]
    fn placement_registry_drops_oldest_at_limit_plus_one() {
        let img = px(1);
        let limit = kettle_vt::GraphicsLimits::default().placements;
        let images = Arc::new(Mutex::new(
            (0..=limit)
                .map(|i| Placement {
                    abs_line: i as u64,
                    col: 0,
                    cell_cols: 1,
                    cell_rows: 1,
                    x_offset_cells: 0.0,
                    y_offset_cells: 0.0,
                    display_cols: 1.0,
                    display_rows: 1.0,
                    img: img.clone(),
                    source_rect: None,
                    source_crop: None,
                    id: None,
                    placement_id: 0,
                    natural_size: false,
                    raster_grid: None,
                    resize_geometry: None,
                    z: 0,
                })
                .collect(),
        ));
        prune(&images, 0);
        let images = images.lock().unwrap();
        assert_eq!(images.len(), limit);
        assert_eq!(images[0].abs_line, 1, "oldest placement is evicted first");
    }

    #[test]
    fn prune_uses_monotonic_rows_and_an_exclusive_placement_end() {
        let img = px(1);
        let images = Arc::new(Mutex::new(vec![
            Placement {
                abs_line: 40,
                col: 0,
                cell_cols: 1,
                cell_rows: 2,
                x_offset_cells: 0.0,
                y_offset_cells: 0.0,
                display_cols: 1.0,
                display_rows: 2.0,
                img: img.clone(),
                source_rect: None,
                source_crop: None,
                id: Some(1),
                placement_id: 0,
                natural_size: false,
                raster_grid: None,
                resize_geometry: None,
                z: 0,
            },
            Placement {
                abs_line: 42,
                col: 0,
                cell_cols: 1,
                cell_rows: 1,
                x_offset_cells: 0.0,
                y_offset_cells: 0.0,
                display_cols: 1.0,
                display_rows: 1.0,
                img,
                source_rect: None,
                source_crop: None,
                id: Some(2),
                placement_id: 0,
                natural_size: false,
                raster_grid: None,
                resize_geometry: None,
                z: 0,
            },
            Placement {
                abs_line: u64::MAX,
                col: 0,
                cell_cols: 1,
                cell_rows: 1,
                x_offset_cells: 0.0,
                y_offset_cells: 0.0,
                display_cols: 1.0,
                display_rows: 1.0,
                img: px(3),
                source_rect: None,
                source_crop: None,
                id: Some(3),
                placement_id: 0,
                natural_size: false,
                raster_grid: None,
                resize_geometry: None,
                z: 0,
            },
        ]));

        prune(&images, 42);

        let images = images.lock().unwrap();
        assert_eq!(images.len(), 2);
        assert_eq!(images[0].id, Some(2));
        assert_eq!(images[0].abs_line, 42);
        assert_eq!(images[1].id, Some(3));
        assert_eq!(images[1].abs_line, u64::MAX);
    }
}
