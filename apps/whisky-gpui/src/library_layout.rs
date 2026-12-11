//! Target geometry for the existing three library presentations.
//! Animation state belongs to GPUI Base, keyed by game identity in `main.rs`.
//!
//! The mixed shelf packs rows with the same sliding-window knapsack DP as
//! WhiskyCore's `LibraryCoverGrid.swift`; keep the two in step when either
//! changes so macOS and Linux present identical rows.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug)]
pub struct LibraryLayout {
    pub cards: Vec<(usize, CardRect)>,
    pub height: f32,
    /// The cover width the layout actually drew, which is the chosen width when
    /// there is one and the filled column width otherwise. The size control
    /// parks its thumb here so an automatic layout still reads truthfully.
    pub cover_width: f32,
}

/// Which side of the central rail a staggered card sits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaggeredSide {
    Left,
    Right,
}

/// One card target in the staggered two-column timeline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StaggeredCard {
    /// Index into the library's entry list.
    pub index: usize,
    /// Card rect in content space.
    pub rect: CardRect,
    /// The column the card occupies; drives the connector direction.
    pub side: StaggeredSide,
    /// Content-space rail node centre — the card's vertical middle.
    pub node_y: f32,
}

/// Geometry for the staggered two-column timeline (mode index 5).
#[derive(Debug)]
pub struct StaggeredLayout {
    pub cards: Vec<StaggeredCard>,
    /// Date/group chips centred on the rail: `(center y, text)`.
    pub markers: Vec<(f32, String)>,
    /// Content height covering the last card plus the trailing margin.
    pub height: f32,
    /// Horizontal centre of the rail in content space.
    pub rail_x: f32,
    /// Rail segment bounds: just past the outermost node/marker.
    pub rail_top: f32,
    pub rail_bottom: f32,
    pub card_width: f32,
    pub card_height: f32,
    /// The cover column width the card body should draw.
    pub cover_width: f32,
    /// Below this column width the card drops its description row.
    pub compact: bool,
}

/// Outer margin of the staggered page, matching the other presentations.
pub const STAGGERED_MARGIN: f32 = 20.;
/// Content-space gap between a card edge and the rail the connector spans.
pub const STAGGERED_RAIL_GAP: f32 = 40.;
/// Vertical gap between two cards in the same column.
const STAGGERED_GAP: f32 = 26.;
const STAGGERED_TOP: f32 = 22.;
const STAGGERED_BOTTOM: f32 = 30.;
/// Extra rail space a group boundary opens for its date chip.
const STAGGERED_MARKER_GAP: f32 = 44.;
/// The rail overshoots the first and last node by this much.
const STAGGERED_RAIL_OVERHANG: f32 = 16.;
/// Narrowest column before the card body squeezes instead of giving up.
pub const STAGGERED_MIN_COLUMN: f32 = 190.;
/// Column width below which the card hides its description row.
pub const STAGGERED_COMPACT: f32 = 330.;

// Timeline (mode index 1) geometry, shared by the layout and the row renderer
// so the two can never drift.
pub const TIMELINE_PADDING: f32 = 24.;
pub const TIMELINE_ROW_GAP: f32 = 12.;
/// Width of the date rail that precedes every card.
pub const TIMELINE_RAIL: f32 = 132.;
pub const TIMELINE_RAIL_COMPACT: f32 = 72.;
/// Cover column width; the cover keeps the library's 2:3 portrait ratio.
pub const TIMELINE_COVER_WIDTH: f32 = 152.;
pub const TIMELINE_COVER_WIDTH_COMPACT: f32 = 128.;
/// Card padding around the cover.
pub const TIMELINE_CARD_PADDING: f32 = 14.;
/// Widest a card may grow before the leftover width stays empty.
pub const TIMELINE_CARD_MAX_WIDTH: f32 = 940.;
/// Detail pane shown beside the list while a card is selected.
pub const TIMELINE_DETAIL_MIN: f32 = 340.;
pub const TIMELINE_DETAIL_MAX: f32 = 460.;
pub const TIMELINE_DETAIL_GAP: f32 = 20.;

pub fn timeline_rail(width: f32) -> f32 {
    if width > 1000. {
        TIMELINE_RAIL
    } else {
        TIMELINE_RAIL_COMPACT
    }
}

pub fn timeline_cover_width(width: f32) -> f32 {
    if width > 1000. {
        TIMELINE_COVER_WIDTH
    } else {
        TIMELINE_COVER_WIDTH_COMPACT
    }
}

pub fn timeline_card_height(width: f32) -> f32 {
    timeline_cover_width(width) * 1.5 + TIMELINE_CARD_PADDING * 2.
}

/// Width of the selected game's detail pane.
pub fn timeline_detail_width(width: f32) -> f32 {
    (width * 0.36).clamp(TIMELINE_DETAIL_MIN, TIMELINE_DETAIL_MAX)
}

/// Width the list keeps; the detail pane takes the rest while one is open.
pub fn timeline_list_width(width: f32, detail: bool) -> f32 {
    if detail {
        (width - timeline_detail_width(width) - TIMELINE_DETAIL_GAP).max(320.)
    } else {
        width
    }
}

/// Narrowest and widest cover the size control can ask for.
pub const MIN_COVER_WIDTH: f32 = 110.;
pub const MAX_COVER_WIDTH: f32 = 320.;
/// The cover width the size readout parks at before the first layout runs.
pub const DEFAULT_COVER_WIDTH: f32 = 140.;
/// The cover width the automatic shelf aims for before snapping to the flush
/// level nearest it, so an untouched window lands on a readable column count.
pub const TARGET_COVER_WIDTH: f32 = 176.;
/// No chosen width: covers divide the row between them.
pub const AUTOMATIC_COVER_WIDTH: f32 = 0.;
/// Cover art width : height. A 2:3 sheet is the source art's ratio, but the
/// shelf crops to 3:4 so rows read tighter and every cover keeps its subject.
pub const SHELF_COVER_RATIO: f32 = 4. / 3.;
/// Outer margin, horizontal gutter, vertical row gap, and external caption band
/// for the bookshelf-aligned grid presentation. Gutter and row gap are equal so
/// the grid keeps one rhythm in both directions.
pub const SHELF_MARGIN: f32 = 32.;
const SHELF_GAP: f32 = 20.;
const SHELF_ROW_GAP: f32 = 20.;
/// Room for the two caption lines (title plus studio/year meta) under a cover.
pub const SHELF_CAPTION_HEIGHT: f32 = 48.;

/// `None` means the row is filled, `Some` is the desired cover width.
///
/// A chosen width cannot also keep the row flush: with a fixed window width the
/// filled size only depends on how many columns fit, so it changes in steps of
/// tens of points. The value therefore steers the pick — the layout snaps to
/// the nearest of [`cover_levels`], the sizes at which covers divide the row
/// exactly — instead of holding the width and leaving edge slack.
pub fn chosen_cover_width(value: f32) -> Option<f32> {
    if value.is_finite() && value > 0. {
        Some(value.clamp(MIN_COVER_WIDTH, MAX_COVER_WIDTH))
    } else {
        None
    }
}

/// Points of row the shelf can lay covers into for a `width`-point viewport.
pub fn shelf_available(width: f32) -> f32 {
    (width - SHELF_MARGIN * 2.).max(1.)
}

/// Column counts the shelf may use for `available` points of row, widest
/// first, restricted to counts that keep covers inside
/// `[MIN_COVER_WIDTH, MAX_COVER_WIDTH]`.
fn column_range(available: f32) -> (usize, usize) {
    let span = available.max(1.) + SHELF_GAP;
    let widest = (span / (MAX_COVER_WIDTH + SHELF_GAP)).ceil().max(1.) as usize;
    let narrowest = (span / (MIN_COVER_WIDTH + SHELF_GAP))
        .floor()
        .max(widest as f32) as usize;
    (widest, narrowest)
}

/// Flush cover widths the shelf can draw for `available` points of row,
/// narrowest first — the steps of the size control. Every entry divides the
/// row exactly, so picking one never leaves a gap at the edges.
pub fn cover_levels(available: f32) -> Vec<f32> {
    let span = available.max(1.) + SHELF_GAP;
    let (widest, narrowest) = column_range(available);
    (widest..=narrowest)
        .rev()
        .map(|columns| span / columns as f32 - SHELF_GAP)
        .collect()
}

/// Column count whose flush cover width is nearest `desired`, restricted to
/// counts that keep covers inside `[MIN_COVER_WIDTH, MAX_COVER_WIDTH]`.
fn cover_columns(available: f32, desired: f32) -> usize {
    let span = available.max(1.) + SHELF_GAP;
    let (widest, narrowest) = column_range(available);
    (widest..=narrowest)
        .min_by(|&a, &b| {
            let left = (span / a as f32 - SHELF_GAP - desired).abs();
            let right = (span / b as f32 - SHELF_GAP - desired).abs();
            left.total_cmp(&right)
        })
        .unwrap_or(1)
}

/// Column count for the untouched size control: the nearest flush level to
/// [`TARGET_COVER_WIDTH`], so the default grid keeps one readable cover size
/// instead of cramming in as many columns as the row allows.
fn automatic_columns(available: f32) -> usize {
    cover_columns(available, TARGET_COVER_WIDTH)
}

impl LibraryLayout {
    /// `cover_width` is the size control's value; [`AUTOMATIC_COVER_WIDTH`]
    /// picks the flush column count nearest [`TARGET_COVER_WIDTH`]. Either way
    /// the layout snaps to a flush level, so every full row reaches both edges
    /// and the reading order stays the caller's index order.
    pub fn shelf_with_width(
        indices: &[usize],
        width: f32,
        cover_width: f32,
        landscape: impl Fn(usize) -> bool,
    ) -> Self {
        let available = shelf_available(width);
        let columns = match chosen_cover_width(cover_width) {
            Some(desired) => cover_columns(available, desired),
            None => automatic_columns(available),
        };
        let unit = (available - (columns - 1) as f32 * SHELF_GAP) / columns as f32;
        let card_height = unit * SHELF_COVER_RATIO + SHELF_CAPTION_HEIGHT;
        let spans: Vec<u32> = indices
            .iter()
            .map(|&index| if landscape(index) { columns.min(2) as u32 } else { 1 })
            .collect();
        let mut cards = Vec::with_capacity(indices.len());
        let mut row_count = 0usize;
        pack_for_each(&spans, columns, |row| {
            let y = SHELF_MARGIN + row_count as f32 * (card_height + SHELF_ROW_GAP);
            let mut column = 0usize;
            for &index in row {
                let span = spans[index] as usize;
                cards.push((
                    indices[index],
                    CardRect {
                        x: SHELF_MARGIN + column as f32 * (unit + SHELF_GAP),
                        y,
                        width: unit * span as f32 + SHELF_GAP * (span - 1) as f32,
                        height: card_height,
                    },
                ));
                column += span;
            }
            row_count += 1;
        });
        Self {
            cards,
            height: SHELF_MARGIN * 2. + row_count as f32 * (card_height + SHELF_ROW_GAP)
                - if row_count == 0 { 0. } else { SHELF_ROW_GAP },
            cover_width: unit,
        }
    }

    pub fn timeline(indices: &[usize], width: f32) -> Self {
        let height = timeline_card_height(width);
        // One column, capped and centred: a row stretched across a wide window
        // strands its text in empty space, and a capped column pinned left
        // strands the same space on one side only.
        let card_width = (width - TIMELINE_PADDING * 2.)
            .min(TIMELINE_CARD_MAX_WIDTH)
            .max(1.);
        let x = ((width - card_width) / 2.).max(TIMELINE_PADDING);
        let rows = indices.len();
        Self {
            cards: indices
                .iter()
                .enumerate()
                .map(|(position, &index)| {
                    (
                        index,
                        CardRect {
                            x,
                            y: TIMELINE_PADDING
                                + position as f32 * (height + TIMELINE_ROW_GAP),
                            width: card_width,
                            height,
                        },
                    )
                })
                .collect(),
            height: TIMELINE_PADDING * 2.
                + rows as f32 * (height + TIMELINE_ROW_GAP)
                - if rows > 0 { TIMELINE_ROW_GAP } else { 0. },
            cover_width: card_width,
        }
    }

    /// The staggered two-column timeline: cards alternate left/right of a
    /// centered rail and the right column hangs half a pitch below the left.
    ///
    /// `label(index, position)` names the date group a card belongs to
    /// (`None` marks no group); a boundary inserts [`STAGGERED_MARKER_GAP`] of
    /// rail space and a centered chip. Every entry keeps the global sort
    /// order — this is a staggered timeline, not shortest-column-first
    /// masonry.
    pub fn staggered(
        indices: &[usize],
        width: f32,
        label: impl Fn(usize, usize) -> Option<String>,
    ) -> StaggeredLayout {
        let card_width = ((width - STAGGERED_MARGIN * 2. - STAGGERED_RAIL_GAP * 2.) / 2.)
            .max(STAGGERED_MIN_COLUMN);
        let cover_width = (card_width * 0.24).clamp(56., 98.);
        let card_height = cover_width * 1.5 + 26.;
        let pitch = card_height + STAGGERED_GAP;
        // Even positions fill the left column, odd the right; the right column
        // starts half a pitch down so neighbours never line up.
        let mut cursor = [STAGGERED_TOP, STAGGERED_TOP + pitch / 2.];
        let mut previous: Option<String> = None;
        let mut markers = Vec::new();
        let mut cards = Vec::with_capacity(indices.len());
        for (position, &index) in indices.iter().enumerate() {
            let group = label(index, position);
            let boundary = if position == 0 {
                group.is_some()
            } else {
                group != previous
            };
            previous = group.clone();
            if boundary {
                cursor[0] += STAGGERED_MARKER_GAP;
                cursor[1] += STAGGERED_MARKER_GAP;
                if let Some(text) = group {
                    markers.push((cursor[0].min(cursor[1]) - STAGGERED_MARKER_GAP / 2., text));
                }
            }
            let column = position % 2;
            let y = cursor[column];
            cursor[column] += pitch;
            cards.push(StaggeredCard {
                index,
                rect: CardRect {
                    x: if column == 0 {
                        STAGGERED_MARGIN
                    } else {
                        width - STAGGERED_MARGIN - card_width
                    },
                    y,
                    width: card_width,
                    height: card_height,
                },
                side: if column == 0 {
                    StaggeredSide::Left
                } else {
                    StaggeredSide::Right
                },
                node_y: y + card_height / 2.,
            });
        }
        let bottom = cards
            .iter()
            .map(|card| card.rect.y + card.rect.height)
            .fold(0_f32, f32::max);
        let (rail_top, rail_bottom) = match cards.first() {
            Some(_) => {
                let first = cards
                    .iter()
                    .map(|card| card.node_y)
                    .fold(f32::MAX, f32::min);
                let last = cards
                    .iter()
                    .map(|card| card.node_y)
                    .fold(f32::MIN, f32::max);
                (
                    first.min(markers.first().map_or(f32::MAX, |marker| marker.0))
                        - STAGGERED_RAIL_OVERHANG,
                    last + STAGGERED_RAIL_OVERHANG,
                )
            }
            None => (0., 0.),
        };
        StaggeredLayout {
            cards,
            markers,
            height: bottom + STAGGERED_BOTTOM,
            rail_x: width / 2.,
            rail_top,
            rail_bottom,
            card_width,
            card_height,
            cover_width,
            compact: card_width < STAGGERED_COMPACT,
        }
    }

    pub fn classic(indices: &[usize], width: f32) -> Self {
        let columns = ((width - 36.) / 310.).floor().max(1.) as usize;
        Self::grid(indices, width, columns, 18., 14., 235.)
    }

    fn grid(
        indices: &[usize],
        width: f32,
        columns: usize,
        padding: f32,
        gap: f32,
        height: f32,
    ) -> Self {
        let card_width =
            ((width - padding * 2. - (columns - 1) as f32 * gap) / columns as f32).max(1.);
        let rows = indices.len().div_ceil(columns);
        Self {
            cards: indices
                .iter()
                .enumerate()
                .map(|(position, &index)| {
                    (
                        index,
                        CardRect {
                            x: padding + (position % columns) as f32 * (card_width + gap),
                            y: padding + (position / columns) as f32 * (height + gap),
                            width: card_width,
                            height,
                        },
                    )
                })
                .collect(),
            height: padding * 2. + rows as f32 * (height + gap) - if rows > 0 { gap } else { 0. },
            cover_width: card_width,
        }
    }
}

const MAX_PACK_WINDOW: usize = 12;
const MAX_PACK_USED: usize = MAX_PACK_WINDOW * 2;
const EMPTY_COST: i64 = i64::MAX;

#[derive(Clone, Copy, Debug)]
struct FastChoice {
    mask: u16,
    cost: i64,
}

impl FastChoice {
    const EMPTY: Self = Self {
        mask: 0,
        cost: EMPTY_COST,
    };
}

/// Lexicographical `<` on ascending position lists represented as `u16` bitmasks.
#[inline]
fn mask_lex_lt(lhs: u16, rhs: u16) -> bool {
    let diff = lhs ^ rhs;
    if diff == 0 {
        return false;
    }
    let first_diff = diff.trailing_zeros();
    let bit = 1u16 << first_diff;
    let after_mask = !((bit << 1).wrapping_sub(1));
    if (lhs & bit) != 0 {
        (rhs & after_mask) != 0
    } else {
        (lhs & after_mask) == 0
    }
}

#[inline]
fn fast_precedes(lhs: FastChoice, rhs: FastChoice) -> bool {
    lhs.cost < rhs.cost || (lhs.cost == rhs.cost && mask_lex_lt(lhs.mask, rhs.mask))
}

#[inline]
fn offset_bit(column: usize) -> u64 {
    if column < 64 { 1u64 << column } else { 0 }
}

/// Compact rows of one- and two-column covers with bounded local reordering,
/// mirroring `LibraryCoverGrid.pack` in WhiskyCore.
#[cfg(test)]
fn pack(spans: &[u32], columns: usize) -> Vec<Vec<usize>> {
    let mut rows = Vec::new();
    pack_for_each(spans, columns, |row| rows.push(row.to_vec()));
    rows
}

fn pack_for_each(spans: &[u32], columns: usize, mut on_row: impl FnMut(&[usize])) {
    let n = spans.len();
    if n == 0 {
        return;
    }
    let mut consumed = vec![false; n];
    let mut head = 0usize;
    let mut previous_landscape_offsets = 0u64;
    let window = MAX_PACK_WINDOW.min((columns + 2).max(4));
    let mut candidates = [0usize; MAX_PACK_WINDOW];
    let mut row_buf = [0usize; MAX_PACK_WINDOW];

    while head < n {
        let mut cand_len = 0usize;
        let mut cursor = head;
        while cursor < n && cand_len < window {
            if !consumed[cursor] {
                candidates[cand_len] = cursor;
                cand_len += 1;
            }
            cursor += 1;
        }
        let cand_slice = &candidates[..cand_len];
        let row_len = select_row_fast(
            cand_slice,
            spans,
            columns,
            previous_landscape_offsets,
            &mut row_buf,
        );
        stagger_row_fast(&mut row_buf[..row_len], spans, previous_landscape_offsets);
        let row = &row_buf[..row_len];
        previous_landscape_offsets = landscape_offsets_mask(row, spans);
        for &index in row {
            consumed[index] = true;
        }
        while head < n && consumed[head] {
            head += 1;
        }
        on_row(row);
    }
}

/// Zero-allocation stack DP equivalent to `LibraryCoverGrid.pack`'s sliding-window knapsack.
fn select_row_fast(
    candidates: &[usize],
    spans: &[u32],
    columns: usize,
    previous_landscape_offsets: u64,
    out: &mut [usize; MAX_PACK_WINDOW],
) -> usize {
    let cand_len = candidates.len();
    let first_span = spans[candidates[0]] as usize;
    let first_penalty =
        i64::from(first_span > 1 && (previous_landscape_offsets & 1) != 0) * 2;

    // `dp[used][count]` stores the best choice with exact `(used, count)`.
    // Since `cand_len <= 12` and each span is `1..=2`, `used <= 24` and `count <= 12`.
    let max_used = columns.min(MAX_PACK_USED);
    let mut dp = [[FastChoice::EMPTY; MAX_PACK_WINDOW + 1]; MAX_PACK_USED + 1];
    let mut count_masks = [0u16; MAX_PACK_USED + 1];

    let mut current_max_used = first_span.min(max_used);
    if first_span <= max_used {
        dp[first_span][1] = FastChoice {
            mask: 1u16,
            cost: first_penalty,
        };
        count_masks[first_span] = 1u16 << 1;
    }

    for position in 1..cand_len {
        let span = spans[candidates[position]] as usize;
        if span == 0 || span > max_used {
            continue;
        }
        let pos_bit = 1u16 << position;
        let max_start = current_max_used.min(max_used - span);
        // Iterate `start_column` descending so in-place updates never read new states.
        for start_column in (1..=max_start).rev() {
            let mut cmask = count_masks[start_column];
            if cmask == 0 {
                continue;
            }
            let used = start_column + span;
            let overlap_penalty = i64::from(
                span > 1 && (previous_landscape_offsets & offset_bit(start_column)) != 0,
            ) * 2;
            while cmask != 0 {
                let count = cmask.trailing_zeros() as usize;
                cmask &= cmask - 1;
                let choice = dp[start_column][count];
                let next_count = count + 1;
                let proposal = FastChoice {
                    mask: choice.mask | pos_bit,
                    cost: choice.cost + (position as i64 - count as i64) + overlap_penalty,
                };
                let slot = &mut dp[used][next_count];
                if slot.cost == EMPTY_COST || fast_precedes(proposal, *slot) {
                    *slot = proposal;
                    count_masks[used] |= 1u16 << next_count;
                }
            }
        }
        current_max_used = (current_max_used + span).min(max_used);
    }

    let mut best_used = first_span;
    let mut best = FastChoice {
        mask: 1u16,
        cost: first_penalty,
    };
    for used in 1..=current_max_used {
        let mut cmask = count_masks[used];
        if cmask == 0 {
            continue;
        }
        while cmask != 0 {
            let count = cmask.trailing_zeros() as usize;
            cmask &= cmask - 1;
            let choice = dp[used][count];
            if used > best_used || (used == best_used && fast_precedes(choice, best)) {
                best_used = used;
                best = choice;
            }
        }
    }

    let mut out_len = 0usize;
    let mut m = best.mask;
    while m != 0 {
        let pos = m.trailing_zeros() as usize;
        m &= m - 1;
        out[out_len] = candidates[pos];
        out_len += 1;
    }
    out_len
}

/// Shifts a wide card within `row[1..]` when it would land on the exact same
/// column index as a wide card in the preceding row, staggering visual weight.
fn stagger_row_fast(row: &mut [usize], spans: &[u32], previous_landscape_offsets: u64) {
    let len = row.len();
    if len <= 2 || previous_landscape_offsets == 0 {
        return;
    }
    let current_offsets = landscape_offsets_mask(row, spans);
    if (current_offsets & previous_landscape_offsets) == 0 {
        return;
    }
    let Some(wide_position) = (1..len).find(|&position| spans[row[position]] > 1) else {
        return;
    };
    let mut best_order = [0usize; MAX_PACK_WINDOW];
    best_order[..len].copy_from_slice(row);
    let mut best_clearance = -1i64;
    let mut candidate = [0usize; MAX_PACK_WINDOW];

    for target in 1..len {
        if target == wide_position {
            continue;
        }
        // Copy `row` with `row[wide_position]` moved to `target`.
        candidate[..len].copy_from_slice(row);
        let item = candidate[wide_position];
        if wide_position < target {
            candidate.copy_within(wide_position + 1..=target, wide_position);
        } else {
            candidate.copy_within(target..wide_position, target + 1);
        }
        candidate[target] = item;

        let offsets = landscape_offsets_mask(&candidate[..len], spans);
        if (offsets & previous_landscape_offsets) != 0 {
            continue;
        }
        let mut clearance = i64::MAX;
        let mut om = offsets;
        while om != 0 {
            let offset = om.trailing_zeros() as i64;
            om &= om - 1;
            let mut min_dist = i64::MAX;
            let mut pm = previous_landscape_offsets;
            while pm != 0 {
                let prev = pm.trailing_zeros() as i64;
                pm &= pm - 1;
                let d = (offset - prev).abs();
                if d < min_dist {
                    min_dist = d;
                }
            }
            if min_dist < clearance {
                clearance = min_dist;
            }
        }
        if clearance == i64::MAX {
            clearance = 0;
        }
        if clearance > best_clearance {
            best_clearance = clearance;
            best_order[..len].copy_from_slice(&candidate[..len]);
        }
    }
    row.copy_from_slice(&best_order[..len]);
}

#[inline]
fn landscape_offsets_mask(row: &[usize], spans: &[u32]) -> u64 {
    let mut offsets = 0u64;
    let mut column = 0usize;
    for &index in row {
        let span = spans[index] as usize;
        if span > 1 {
            offsets |= offset_bit(column);
        }
        column += span;
    }
    offsets
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// The staggered contract: every card stays inside the row, alternates
    /// left/right in order, aligns its node to its own centre, never overlaps,
    /// and the columns keep their half-pitch offset.
    fn check_staggered(layout: &StaggeredLayout, indices: &[usize], width: f32) {
        assert_eq!(
            layout
                .cards
                .iter()
                .map(|card| card.index)
                .collect::<BTreeSet<_>>(),
            indices.iter().copied().collect()
        );
        assert_eq!(layout.cards.len(), indices.len());
        for (position, card) in layout.cards.iter().enumerate() {
            let rect = card.rect;
            assert!(rect.x.is_finite() && rect.y.is_finite());
            assert!(rect.width > 0. && rect.height > 0.);
            assert!(rect.x + rect.width <= width - STAGGERED_MARGIN + 0.01);
            assert!(rect.y + rect.height <= layout.height + 0.01);
            // Node sits on the rail at the card's vertical centre.
            assert!((card.node_y - (rect.y + rect.height / 2.)).abs() < 0.01);
            // The card never reaches the rail: the connector has its band.
            let edge = match card.side {
                StaggeredSide::Left => rect.x + rect.width,
                StaggeredSide::Right => rect.x,
            };
            assert!((layout.rail_x - edge).abs() > 4.);
            assert_eq!(
                card.side,
                if position % 2 == 0 {
                    StaggeredSide::Left
                } else {
                    StaggeredSide::Right
                }
            );
            for other in &layout.cards[position + 1..] {
                let other = other.rect;
                let overlaps = rect.x < other.x + other.width - 0.01
                    && rect.x + rect.width > other.x + 0.01
                    && rect.y < other.y + other.height - 0.01
                    && rect.y + rect.height > other.y + 0.01;
                assert!(!overlaps, "overlapping targets: {rect:?}, {other:?}");
            }
        }
        // Same-column neighbours are exactly one pitch apart plus a whole
        // number of marker gaps opened by group boundaries in between.
        let pitch = layout.card_height + STAGGERED_GAP;
        for pair in layout.cards.windows(2) {
            let dy = pair[1].rect.y - pair[0].rect.y;
            let gaps = (dy - pitch / 2.) / STAGGERED_MARKER_GAP;
            assert!(dy >= pitch / 2. - 0.01 && (gaps - gaps.round()).abs() < 0.01);
        }
        for pair in layout.cards.windows(3) {
            let dy = pair[2].rect.y - pair[0].rect.y;
            let gaps = (dy - pitch) / STAGGERED_MARKER_GAP;
            assert!(
                dy >= pitch - 0.01 && (gaps - gaps.round()).abs() < 0.01 && gaps <= 2.01,
                "same-column spacing must be pitch plus marker gaps: {dy}"
            );
        }
        for (index, (_, _)) in layout.markers.iter().enumerate() {
            assert!(index < layout.cards.len());
        }
    }

    #[test]
    fn staggered_alternates_columns_and_centres_the_rail() {
        let indices: Vec<usize> = (0..6).collect();
        let layout = LibraryLayout::staggered(&indices, 1080., |_, _| None);
        assert_eq!(layout.rail_x, 540.);
        for (position, card) in layout.cards.iter().enumerate() {
            assert_eq!(
                card.side,
                if position % 2 == 0 {
                    StaggeredSide::Left
                } else {
                    StaggeredSide::Right
                }
            );
        }
        // Right column hangs half a pitch below the left.
        let pitch = layout.card_height + STAGGERED_GAP;
        assert!((layout.cards[1].rect.y - layout.cards[0].rect.y - pitch / 2.).abs() < 0.01);
        // Column inner edges keep the rail gap on both sides.
        let left = layout.cards[0].rect;
        assert!((left.x + left.width - (layout.rail_x - STAGGERED_RAIL_GAP)).abs() < 0.01);
        let right = layout.cards[1].rect;
        assert!((right.x - (layout.rail_x + STAGGERED_RAIL_GAP)).abs() < 0.01);
        // The rail outlives the outermost nodes but not the content.
        assert!(layout.rail_top < layout.cards[0].node_y);
        assert!(layout.rail_bottom > layout.cards[5].node_y);
        assert!(layout.rail_bottom <= layout.height);
    }

    #[test]
    fn staggered_markers_open_rail_space_and_shift_later_cards() {
        let indices: Vec<usize> = (0..6).collect();
        let plain = LibraryLayout::staggered(&indices, 1080., |_, _| None);
        let grouped = LibraryLayout::staggered(&indices, 1080., |i, _| {
            Some(if i < 3 { "今天" } else { "更早" }.to_owned())
        });
        assert_eq!(grouped.markers.len(), 2);
        assert_eq!(grouped.markers[0].1, "今天");
        assert_eq!(grouped.markers[1].1, "更早");
        // Both boundaries (the leading chip and the group change) push the
        // rest of the timeline down one marker gap each.
        let shifted = grouped.cards[3].rect.y - plain.cards[3].rect.y;
        assert!((shifted - 2. * STAGGERED_MARKER_GAP).abs() < 0.01);
        // Same-column spacing across a boundary gains exactly one marker gap.
        let pitch = grouped.card_height + STAGGERED_GAP;
        assert!(
            (grouped.cards[4].rect.y - grouped.cards[2].rect.y - pitch - STAGGERED_MARKER_GAP)
                .abs()
                < 0.01
        );
    }

    #[test]
    fn staggered_handles_empty_and_missing_labels() {
        let empty = LibraryLayout::staggered(&[], 1080., |_, _| None);
        assert!(empty.cards.is_empty());
        assert!(empty.markers.is_empty());
        assert_eq!(empty.rail_top, empty.rail_bottom);
        // A mixed run: an unlabeled card joins the previous group.
        let mixed = LibraryLayout::staggered(&(0..3).collect::<Vec<_>>(), 1080., |i, _| match i {
            0 => Some("今天".to_owned()),
            _ => None,
        });
        assert_eq!(
            mixed.markers.len(),
            1,
            "only the leading label marks a group"
        );
    }

    fn check(layout: &LibraryLayout, indices: &[usize], width: f32) {
        assert_eq!(
            layout
                .cards
                .iter()
                .map(|(id, _)| *id)
                .collect::<BTreeSet<_>>(),
            indices.iter().copied().collect()
        );
        assert_eq!(layout.cards.len(), indices.len());
        for (position, (_, rect)) in layout.cards.iter().enumerate() {
            assert!(rect.x.is_finite() && rect.y.is_finite());
            assert!(rect.width > 0. && rect.height > 0.);
            assert!(rect.x + rect.width <= width + 0.01);
            assert!(rect.y + rect.height <= layout.height + 0.01);
            for (_, other) in &layout.cards[position + 1..] {
                let overlaps = rect.x < other.x + other.width - 0.01
                    && rect.x + rect.width > other.x + 0.01
                    && rect.y < other.y + other.height - 0.01
                    && rect.y + rect.height > other.y + 0.01;
                assert!(!overlaps, "overlapping targets: {rect:?}, {other:?}");
            }
        }
    }

    #[test]
    fn layouts_keep_every_game_in_bounds_across_column_breakpoints() {
        for width in [
            200., 599., 600., 763., 764., 999., 1000., 1001., 1080., 1600.,
        ] {
            for count in [0, 1, 2, 9, 35, 100] {
                let indices: Vec<_> = (0..count).collect();
                check(
                    &shelf(&indices, width, |i| i % 3 == 0),
                    &indices,
                    width,
                );
                check(
                    &shelf(&indices, width, |_| true),
                    &indices,
                    width,
                );
                check(&LibraryLayout::classic(&indices, width), &indices, width);
                check(&LibraryLayout::timeline(&indices, width), &indices, width);
            }
        }
        for width in [560., 640., 800., 1080., 1600.] {
            for count in [0, 1, 2, 3, 9, 35, 100] {
                let indices: Vec<_> = (0..count).collect();
                let layout =
                    LibraryLayout::staggered(&indices, width, |i, _| {
                        (i % 5 == 0).then(|| i.to_string())
                    });
                check_staggered(&layout, &indices, width);
            }
        }
    }

    #[test]
    fn mixed_shelf_preserves_baseline_packing_and_padding() {
        let layout = shelf(&[0, 1, 2, 3, 4], 700., |i| i == 1 || i == 2);
        // Three columns: portrait + landscape, landscape, portrait + portrait.
        assert_eq!(
            layout.cards.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            [0, 1, 2, 3, 4]
        );
        let a = layout.cards[0].1;
        let b = layout.cards[1].1;
        assert_eq!((a.x, a.y), (SHELF_MARGIN, SHELF_MARGIN));
        assert!((b.width - (a.width * 2. + SHELF_GAP)).abs() < 0.01);
        assert!(
            (layout.height - (SHELF_MARGIN * 2. + 3. * a.height + 2. * SHELF_ROW_GAP)).abs() < 0.01
        );
    }

    #[test]
    fn cover_levels_divide_the_row_exactly() {
        for width in [200., 500., 700., 1000., 1600., 2400.] {
            let available = shelf_available(width);
            let levels = cover_levels(available);
            assert!(!levels.is_empty());
            for pair in levels.windows(2) {
                assert!(pair[0] < pair[1]);
            }
            for &level in &levels {
                let columns = ((available + SHELF_GAP) / (level + SHELF_GAP)).round();
                let filled = columns * level + (columns - 1.) * SHELF_GAP;
                assert!((filled - available).abs() < 0.01);
                assert!(level >= MIN_COVER_WIDTH - 0.01 && level <= MAX_COVER_WIDTH + 0.01);
            }
        }
    }

    #[test]
    fn chosen_cover_width_snaps_to_the_nearest_flush_level() {
        let layout = LibraryLayout::shelf_with_width(&[0, 1, 2, 3, 4], 1000., 180., |_| false);
        let available = shelf_available(1000.);
        let unit = (available + SHELF_GAP) / 5. - SHELF_GAP;
        assert!((layout.cover_width - unit).abs() < 0.01);
        assert_eq!(layout.cards.len(), 5);
        // Flush on both edges: first card at the margin, last card at the far margin.
        assert!((layout.cards[0].1.x - SHELF_MARGIN).abs() < 0.01);
        assert!(
            (layout.cards[0].1.height - (unit * SHELF_COVER_RATIO + SHELF_CAPTION_HEIGHT)).abs()
                < 0.01
        );
        assert!(
            (layout.cards[4].1.x + layout.cards[4].1.width - (1000. - SHELF_MARGIN)).abs() < 0.01
        );
    }

    #[test]
    fn chosen_cover_width_only_lands_on_flush_levels() {
        // Every chosen size snaps to a level the row divides exactly, so a full
        // row always reaches both edges no matter where the control lands.
        for width in [700., 1000., 1600.] {
            let levels = cover_levels(shelf_available(width));
            for step in 0 ..= 105 {
                let chosen = 110. + step as f32 * 2.;
                let layout =
                    LibraryLayout::shelf_with_width(&(0..24).collect::<Vec<_>>(), width, chosen, |_| false);
                assert!(levels.iter().any(|level| (layout.cover_width - level).abs() < 0.01));
                assert!((layout.cards[0].1.x - SHELF_MARGIN).abs() < 0.01);
                for (_, card) in &layout.cards {
                    assert!(card.x + card.width <= width - SHELF_MARGIN + 0.01);
                }
            }
        }
    }

    #[test]
    fn automatic_width_still_fills_the_row() {
        let width = 520.;
        let indices: Vec<usize> = (0..8).collect();
        let layout = shelf(&indices, width, |_| false);
        let available = shelf_available(width);
        let columns = automatic_columns(available);
        let unit = (available + SHELF_GAP) / columns as f32 - SHELF_GAP;
        assert!((layout.cover_width - unit).abs() < 0.01);
        assert!((layout.cards[0].1.x - SHELF_MARGIN).abs() < 0.01);
        let last_in_first_row = layout.cards[columns - 1].1;
        assert!(
            (last_in_first_row.x + last_in_first_row.width - (width - SHELF_MARGIN)).abs() < 0.01
        );
    }

    /// The uniform shelf never reorders: cards flow strictly by position,
    /// row-major, so the grid's reading order always matches the sort order.
    #[test]
    fn uniform_shelf_keeps_strict_reading_order() {
        let indices: Vec<usize> = (0..40).collect();
        let width = 900.;
        let layout =
            LibraryLayout::shelf_with_width(&indices, width, AUTOMATIC_COVER_WIDTH, |_| false);
        assert_eq!(
            layout.cards.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            indices
        );
        let columns = automatic_columns(shelf_available(width));
        let step = layout.cover_width + SHELF_GAP;
        for (position, (_, rect)) in layout.cards.iter().enumerate() {
            assert!(
                (rect.x - (SHELF_MARGIN + (position % columns) as f32 * step)).abs() < 0.01
            );
            assert!(
                (rect.y
                    - (SHELF_MARGIN
                        + (position / columns) as f32 * (rect.height + SHELF_ROW_GAP)))
                .abs()
                    < 0.01
            );
        }
    }

    #[test]
    fn chosen_cover_width_is_clamped_to_the_supported_range() {
        assert_eq!(chosen_cover_width(40.), Some(MIN_COVER_WIDTH));
        assert_eq!(chosen_cover_width(9_000.), Some(MAX_COVER_WIDTH));
        assert_eq!(chosen_cover_width(AUTOMATIC_COVER_WIDTH), None);
        assert_eq!(chosen_cover_width(-5.), None);
        assert_eq!(chosen_cover_width(f32::NAN), None);
    }

    #[test]
    fn reordering_and_filtering_keep_identity_attached_to_the_game() {
        let before = LibraryLayout::classic(&[7, 2, 9, 4], 1080.);
        let after = LibraryLayout::classic(&[4, 9, 2, 7], 1080.);
        assert_eq!(before.cards[0].1, after.cards[0].1);
        assert_eq!((before.cards[0].0, after.cards[0].0), (7, 4));
        let filtered = LibraryLayout::classic(&[9, 7], 1080.);
        assert_eq!(
            filtered.cards.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            [9, 7]
        );

        let shelf_filtered = shelf(&[9, 7], 1080., |_| false);
        assert_eq!(
            shelf_filtered.cards.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            [9, 7]
        );
    }

    fn mixed_spans(landscape: &[bool], columns: usize) -> Vec<u32> {
        landscape
            .iter()
            .map(|&wide| if wide { columns.min(2) as u32 } else { 1 })
            .collect()
    }

    #[test]
    fn rows_cover_every_entry_and_respect_column_capacity() {
        let landscape = [false, true, false, true, true, false, false, true];
        for columns in [1, 2, 3, 6, 9] {
            let spans = mixed_spans(&landscape, columns);
            let rows = pack(&spans, columns);
            let mut seen: Vec<usize> = rows.iter().flatten().copied().collect();
            seen.sort_unstable();
            assert_eq!(seen, (0..landscape.len()).collect::<Vec<_>>());
            if columns == 1 {
                assert_eq!(
                    rows.iter().flatten().copied().collect::<Vec<_>>(),
                    (0..landscape.len()).collect::<Vec<_>>()
                );
            }
            let mut remaining: BTreeSet<usize> = (0..landscape.len()).collect();
            for row in rows {
                assert_eq!(row.first().copied(), remaining.iter().next().copied());
                assert!(row.iter().map(|&index| spans[index] as usize).sum::<usize>() <= columns);
                for &index in &row {
                    assert_eq!(spans[index], if landscape[index] { columns.min(2) as u32 } else { 1 });
                }
                remaining.retain(|index| !row.contains(index));
            }
        }
    }

    #[test]
    fn staggers_consecutive_row_landscape_columns() {
        // Two 6-column rows each with 4 portraits and 1 landscape at the tail:
        // row 0 places the wide cover at column 4; row 1 shifts its wide cover
        // away from column 4.
        let landscape = [
            false, false, false, false, true, //
            false, false, false, false, true,
        ];
        let rows = pack(&mixed_spans(&landscape, 6), 6);
        assert_eq!(rows[0], vec![0, 1, 2, 3, 4]);
        assert_eq!(*rows[1].first().unwrap(), 5);
        assert_ne!(*rows[1].last().unwrap(), 9);
        assert_eq!(
            rows[1].iter().copied().collect::<BTreeSet<_>>(),
            (5..=9).collect()
        );
    }

    #[test]
    fn fills_screenshot_gap_with_nearby_portrait() {
        let mut landscape = [false; 21];
        landscape[4] = true;
        landscape[14] = true;
        let rows = pack(&mixed_spans(&landscape, 8), 8);
        assert_eq!(rows[0], (0..=6).collect::<Vec<_>>());
        assert_eq!(rows[1], vec![7, 8, 9, 10, 11, 12, 13, 15]);
        assert_eq!(*rows[2].first().unwrap(), 14);
        let narrow = pack(&mixed_spans(&[false, true, true, false], 2), 2);
        assert_eq!(narrow, vec![vec![0, 3], vec![1], vec![2]]);
    }

    #[test]
    fn prefers_sorted_rows_and_bounds_lookahead() {
        let sorted = pack(&mixed_spans(&[false, true, true, false], 3), 3);
        assert_eq!(sorted, vec![vec![0, 1], vec![2, 3]]);
        let distant = {
            let mut landscape = vec![false];
            landscape.extend(std::iter::repeat_n(true, 10));
            landscape.push(false);
            landscape
        };
        let rows = pack(&mixed_spans(&distant, 2), 2);
        assert_eq!(rows[0], vec![0]);
        assert_eq!(
            rows.iter().flatten().copied().collect::<Vec<_>>(),
            (0..distant.len()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn dynamic_programming_maximizes_row_fill() {
        for pattern in 0..128u32 {
            let landscape: Vec<bool> = (0..7).map(|bit| pattern & (1 << bit) != 0).collect();
            for columns in 1..=4 {
                let spans = mixed_spans(&landscape, columns);
                let rows = pack(&spans, columns);
                let window = 12.min((columns + 2).max(4));
                let mut pending: Vec<usize> = (0..landscape.len()).collect();
                for row in rows {
                    let window: Vec<usize> = pending.iter().copied().take(window).collect();
                    let mut best_used = 0;
                    for mask in 1..(1usize << window.len()) {
                        if mask & 1 == 0 {
                            continue;
                        }
                        let used: usize = (0..window.len())
                            .filter(|bit| mask & (1 << bit) != 0)
                            .map(|bit| spans[window[bit]] as usize)
                            .sum();
                        if used <= columns {
                            best_used = best_used.max(used);
                        }
                    }
                    let used: usize = row.iter().map(|&index| spans[index] as usize).sum();
                    assert_eq!(
                        used, best_used,
                        "pattern {pattern}, columns {columns}, row {row:?}"
                    );
                    pending.retain(|index| !row.contains(index));
                }
                assert!(pending.is_empty());
            }
        }
    }

    /// The automatic shelf, as every call site outside the size control gets it.
    fn shelf(indices: &[usize], width: f32, landscape: impl Fn(usize) -> bool) -> LibraryLayout {
        LibraryLayout::shelf_with_width(indices, width, AUTOMATIC_COVER_WIDTH, landscape)
    }

    #[test]
    fn wide_shelf_covers_include_the_gutter_and_share_height() {
        let layout = shelf(&[0, 1, 2], 520., |index| index == 0 || index == 2);
        let (_, portrait) = layout.cards[1];
        let (_, landscape) = layout.cards[0];
        let (_, second_row) = layout.cards[2];
        assert!((landscape.width - (portrait.width * 2. + SHELF_GAP)).abs() < 0.01);
        assert_eq!(landscape.height, portrait.height);
        assert_eq!((landscape.x, landscape.y), (SHELF_MARGIN, SHELF_MARGIN));
        assert!((portrait.x - (SHELF_MARGIN + landscape.width + SHELF_GAP)).abs() < 0.01);
        assert!((second_row.y - (SHELF_MARGIN + portrait.height + SHELF_ROW_GAP)).abs() < 0.01);
    }
}

// ---------------------------------------------------------------------------
// Perf ablation suite (`layout`).
//
// Restores the exact pre-5901e778 BTreeMap/BTreeSet/Vec knapsack DP
// (`pack_btree_reference`) under `#[cfg(test)]` so `perf_layout_pack_dp`
// measures the true baseline algorithm against the zero-allocation stack
// bitmask DP (`pack_for_each`).
// ---------------------------------------------------------------------------
#[cfg(test)]
mod perf_ablation {
    use super::*;
    use crate::perf_harness::{measure_us, reps, PerfRecord, SummaryStats, Xorshift64};
    use std::collections::{BTreeMap, BTreeSet};
    use std::hint::black_box;

    #[derive(Clone, Debug)]
    struct BTreeChoice {
        positions: Vec<usize>,
        cost: i64,
    }

    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    struct BTreeCapacity {
        used: usize,
        count: usize,
    }

    fn precedes_btree(lhs: &BTreeChoice, rhs: &BTreeChoice) -> bool {
        lhs.cost < rhs.cost || (lhs.cost == rhs.cost && lhs.positions < rhs.positions)
    }

    fn landscape_offsets_btree(row: &[usize], spans: &[u32]) -> BTreeSet<usize> {
        let mut offsets = BTreeSet::new();
        let mut column = 0;
        for &index in row {
            let span = spans[index] as usize;
            if span > 1 {
                offsets.insert(column);
            }
            column += span;
        }
        offsets
    }

    fn select_row_btree(
        candidates: &[usize],
        spans: &[u32],
        columns: usize,
        previous_landscape_offsets: &BTreeSet<usize>,
    ) -> Vec<usize> {
        let first_span = spans[candidates[0]] as usize;
        let first_penalty =
            i64::from(first_span > 1 && previous_landscape_offsets.contains(&0)) * 2;
        let first = BTreeCapacity {
            used: first_span,
            count: 1,
        };
        let mut choices = BTreeMap::from([(
            first,
            BTreeChoice {
                positions: vec![0],
                cost: first_penalty,
            },
        )]);
        for position in 1..candidates.len() {
            let mut updated = choices.clone();
            let span = spans[candidates[position]] as usize;
            for (&capacity, choice) in &choices {
                let start_column = capacity.used;
                let used = start_column + span;
                if used > columns {
                    continue;
                }
                let key = BTreeCapacity {
                    used,
                    count: capacity.count + 1,
                };
                let overlap_penalty =
                    i64::from(span > 1 && previous_landscape_offsets.contains(&start_column)) * 2;
                let mut positions = choice.positions.clone();
                positions.push(position);
                let proposal = BTreeChoice {
                    positions,
                    cost: choice.cost
                        + (position as i64 - capacity.count as i64)
                        + overlap_penalty,
                };
                match updated.get(&key) {
                    Some(existing) => {
                        if precedes_btree(&proposal, existing) {
                            updated.insert(key, proposal);
                        }
                    }
                    None => {
                        updated.insert(key, proposal);
                    }
                }
            }
            choices = updated;
        }
        let mut best_capacity = first;
        let mut best = choices.get(&first).cloned().unwrap_or(BTreeChoice {
            positions: vec![0],
            cost: first_penalty,
        });
        for (&capacity, choice) in &choices {
            if capacity.used > best_capacity.used
                || (capacity.used == best_capacity.used && precedes_btree(choice, &best))
            {
                best_capacity = capacity;
                best = choice.clone();
            }
        }
        best.positions
            .iter()
            .map(|&position| candidates[position])
            .collect()
    }

    fn stagger_row_btree(
        row: Vec<usize>,
        spans: &[u32],
        previous_landscape_offsets: &BTreeSet<usize>,
    ) -> Vec<usize> {
        if row.len() <= 2 || previous_landscape_offsets.is_empty() {
            return row;
        }
        let current_offsets = landscape_offsets_btree(&row, spans);
        if current_offsets.is_disjoint(previous_landscape_offsets) {
            return row;
        }
        let Some(wide_position) = (1..row.len()).find(|&position| spans[row[position]] > 1) else {
            return row;
        };
        let mut best_order = row.clone();
        let mut best_clearance = -1i64;
        for target in 1..row.len() {
            if target == wide_position {
                continue;
            }
            let mut candidate = row.clone();
            let item = candidate.remove(wide_position);
            candidate.insert(target, item);
            let offsets = landscape_offsets_btree(&candidate, spans);
            if !offsets.is_disjoint(previous_landscape_offsets) {
                continue;
            }
            let clearance = offsets
                .iter()
                .map(|&offset| {
                    previous_landscape_offsets
                        .iter()
                        .map(|previous| (offset as i64 - *previous as i64).abs())
                        .min()
                        .unwrap_or(0)
                })
                .min()
                .unwrap_or(0);
            if clearance > best_clearance {
                best_clearance = clearance;
                best_order = candidate;
            }
        }
        best_order
    }

    /// Exact pre-5901e778 BTreeMap/BTreeSet/Vec sliding-window knapsack packer.
    fn pack_btree_reference(spans: &[u32], columns: usize) -> Vec<Vec<usize>> {
        let mut consumed = vec![false; spans.len()];
        let mut head = 0;
        let mut rows = Vec::new();
        let mut previous_landscape_offsets = BTreeSet::new();
        let window = 12.min((columns + 2).max(4));
        while head < spans.len() {
            let mut candidates = Vec::with_capacity(window);
            let mut cursor = head;
            while cursor < spans.len() && candidates.len() < window {
                if !consumed[cursor] {
                    candidates.push(cursor);
                }
                cursor += 1;
            }
            let selected = select_row_btree(&candidates, spans, columns, &previous_landscape_offsets);
            let row = stagger_row_btree(selected, spans, &previous_landscape_offsets);
            previous_landscape_offsets = landscape_offsets_btree(&row, spans);
            for &index in &row {
                consumed[index] = true;
            }
            while head < spans.len() && consumed[head] {
                head += 1;
            }
            rows.push(row);
        }
        rows
    }

    fn seeded_spans(len: usize, seed: u64, columns: usize) -> Vec<u32> {
        let mut rng = Xorshift64::new(seed ^ 0x517C_C1B7_2722_0A95);
        let wide_span = columns.min(2) as u32;
        (0..len)
            .map(|_| {
                // ~33% wide landscape covers, matching realistic library mix.
                if rng.next_usize(3) == 0 {
                    wide_span
                } else {
                    1
                }
            })
            .collect()
    }

    #[test]
    fn pack_fast_matches_btree_reference() {
        for &seed in &[1u64, 7, 42, 1337, 90210] {
            for &len in &[0usize, 1, 5, 12, 13, 40, 64, 200] {
                for columns in [1usize, 2, 3, 4, 6, 8] {
                    let spans = seeded_spans(len, seed.wrapping_add(len as u64), columns);
                    let expected = pack_btree_reference(&spans, columns);
                    let via_wrapper = pack(&spans, columns);
                    let mut via_fast: Vec<Vec<usize>> = Vec::new();
                    pack_for_each(&spans, columns, |row| via_fast.push(row.to_vec()));
                    assert_eq!(
                        via_fast, expected,
                        "pack_for_each diverged from BTreeMap reference: seed={seed} len={len} columns={columns}"
                    );
                    assert_eq!(via_wrapper, expected);
                    let mut flat: Vec<usize> = via_fast.iter().flatten().copied().collect();
                    flat.sort_unstable();
                    assert_eq!(flat, (0..len).collect::<Vec<_>>());
                }
            }
        }
    }

    #[test]
    fn pack_fast_matches_reference_pack() {
        pack_fast_matches_btree_reference();
    }

    #[test]
    #[ignore = "perf ablation: pre-5901e778 BTreeMap DP vs stack bitmask pack_for_each"]
    fn perf_layout_pack_dp() {
        for &n in &[500usize, 2000, 10000] {
            for &columns in &[3usize, 6] {
                let spans = seeded_spans(n, 4242 + n as u64, columns);
                let n_reps = if n >= 10000 {
                    reps(7, 3)
                } else {
                    reps(21, 5)
                };
                let group = format!("layout_pack_dp_n{n}_c{columns}");
                let params = serde_json::json!({"n": n, "columns": columns});

                let btree_samples = measure_us(1, n_reps, || {
                    pack_btree_reference(black_box(&spans), black_box(columns)).len()
                });
                let btree_med = SummaryStats::compute(&btree_samples).median;
                PerfRecord::from_samples(
                    "layout",
                    format!("pack_dp_n{n}_c{columns}__btree_ref"),
                    &group,
                    "btree_ref",
                    true,
                    params.clone(),
                    "us",
                    btree_samples,
                    serde_json::json!({"ns_per_item": (btree_med * 1000.0) / n as f64}),
                )
                .emit(&format!("n={n} cols={columns} variant=btree_ref"));

                let vec_samples = measure_us(1, n_reps, || {
                    pack(black_box(&spans), black_box(columns)).len()
                });
                let vec_med = SummaryStats::compute(&vec_samples).median;
                PerfRecord::from_samples(
                    "layout",
                    format!("pack_dp_n{n}_c{columns}__pack_vec_wrapper"),
                    &group,
                    "pack_vec_wrapper",
                    false,
                    params.clone(),
                    "us",
                    vec_samples,
                    serde_json::json!({"ns_per_item": (vec_med * 1000.0) / n as f64}),
                )
                .emit(&format!("n={n} cols={columns} variant=pack_vec_wrapper"));

                let fast_samples = measure_us(1, n_reps, || {
                    let mut rows = 0usize;
                    let mut checksum = 0usize;
                    pack_for_each(black_box(&spans), black_box(columns), |row| {
                        rows += 1;
                        checksum = checksum.wrapping_add(row.iter().sum::<usize>());
                    });
                    rows ^ checksum
                });
                let fast_med = SummaryStats::compute(&fast_samples).median;
                PerfRecord::from_samples(
                    "layout",
                    format!("pack_dp_n{n}_c{columns}__pack_for_each"),
                    &group,
                    "pack_for_each",
                    false,
                    params,
                    "us",
                    fast_samples,
                    serde_json::json!({
                        "ns_per_item": (fast_med * 1000.0) / n as f64,
                        "speedup_vs_btree": btree_med / fast_med.max(1e-9),
                    }),
                )
                .emit(&format!(
                    "n={n} cols={columns} speedup={:.2}",
                    btree_med / fast_med.max(1e-9)
                ));
            }
        }
    }

    #[test]
    #[ignore = "perf ablation: layout entry-point scaling from 24 to 50k cards"]
    fn perf_layout_scaling() {
        for &n in &[24usize, 100, 500, 2000, 10000, 50000] {
            let indices: Vec<usize> = (0..n).collect();
            let n_reps = if n <= 500 {
                reps(21, 5)
            } else if n <= 2000 {
                reps(11, 3)
            } else {
                reps(5, 3)
            };

            let shelf_samples = measure_us(1, n_reps, || {
                LibraryLayout::shelf_with_width(
                    black_box(&indices),
                    1440.0,
                    AUTOMATIC_COVER_WIDTH,
                    |i| i % 3 == 0,
                )
                .cards
                .len()
            });
            let shelf_med = SummaryStats::compute(&shelf_samples).median;
            PerfRecord::from_samples(
                "layout",
                format!("layout_shelf__n{n}"),
                "scaling_layout_shelf",
                format!("n{n}"),
                false,
                serde_json::json!({"n": n, "layout": "shelf", "width": 1440}),
                "us",
                shelf_samples,
                serde_json::json!({"ns_per_item": (shelf_med * 1000.0) / n as f64}),
            )
            .emit(&format!("ns_per_item={:.1}", (shelf_med * 1000.0) / n as f64));

            let classic_samples = measure_us(1, n_reps, || {
                LibraryLayout::classic(black_box(&indices), 1440.0)
                    .cards
                    .len()
            });
            let classic_med = SummaryStats::compute(&classic_samples).median;
            PerfRecord::from_samples(
                "layout",
                format!("layout_classic__n{n}"),
                "scaling_layout_classic",
                format!("n{n}"),
                false,
                serde_json::json!({"n": n, "layout": "classic", "width": 1440}),
                "us",
                classic_samples,
                serde_json::json!({"ns_per_item": (classic_med * 1000.0) / n as f64}),
            )
            .emit(&format!(
                "ns_per_item={:.1}",
                (classic_med * 1000.0) / n as f64
            ));

            let timeline_samples = measure_us(1, n_reps, || {
                LibraryLayout::timeline(black_box(&indices), 1440.0)
                    .cards
                    .len()
            });
            let timeline_med = SummaryStats::compute(&timeline_samples).median;
            PerfRecord::from_samples(
                "layout",
                format!("layout_timeline__n{n}"),
                "scaling_layout_timeline",
                format!("n{n}"),
                false,
                serde_json::json!({"n": n, "layout": "timeline", "width": 1440}),
                "us",
                timeline_samples,
                serde_json::json!({"ns_per_item": (timeline_med * 1000.0) / n as f64}),
            )
            .emit(&format!(
                "ns_per_item={:.1}",
                (timeline_med * 1000.0) / n as f64
            ));

            let staggered_samples = measure_us(1, n_reps, || {
                LibraryLayout::staggered(black_box(&indices), 1440.0, |index, _| {
                    (index % 250 == 0).then(|| "2024".to_string())
                })
                .cards
                .len()
            });
            let staggered_med = SummaryStats::compute(&staggered_samples).median;
            PerfRecord::from_samples(
                "layout",
                format!("layout_staggered__n{n}"),
                "scaling_layout_staggered",
                format!("n{n}"),
                false,
                serde_json::json!({"n": n, "layout": "staggered", "width": 1440}),
                "us",
                staggered_samples,
                serde_json::json!({"ns_per_item": (staggered_med * 1000.0) / n as f64}),
            )
            .emit(&format!(
                "ns_per_item={:.1}",
                (staggered_med * 1000.0) / n as f64
            ));
        }
    }
}