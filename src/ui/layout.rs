use crate::ui::model::{Document, LayoutMode};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Layout emits at most this many actual nodes and at most 4096 rows per range.
pub const MAX_LAYOUT_ITEMS: usize = 65_536;
pub const MAX_VISIBLE_ROWS: u64 = 4096;
pub const MAX_FRAME_ROWS: u64 = 65_536;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}
pub type Viewport = Rect;
impl Rect {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
    pub fn intersection(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        Self {
            x,
            y,
            width: ((self.x as f64 + self.width as f64).min(other.x as f64 + other.width as f64)
                - x as f64)
                .max(0.0) as f32,
            height: ((self.y as f64 + self.height as f64).min(other.y as f64 + other.height as f64)
                - y as f64)
                .max(0.0) as f32,
        }
    }
    pub fn is_empty(self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }
    pub fn contains(self, x: f32, y: f32) -> bool {
        x.is_finite()
            && y.is_finite()
            && x >= self.x
            && y >= self.y
            && (x as f64) < self.x as f64 + self.width as f64
            && (y as f64) < self.y as f64 + self.height as f64
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayoutItem {
    pub id: String,
    pub rect: Rect,
    pub clip: Rect,
    pub depth: u32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VirtualRange {
    pub id: String,
    pub start: u64,
    pub end: u64,
    pub row_height: f32,
    pub total_rows: u64,
    pub offset_y: f32,
    pub truncated: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScrollRegion {
    pub id: String,
    pub content_height: f64,
    pub viewport_height: f32,
    pub scroll_y: f64,
    pub max_scroll_y: f64,
    pub scroll_row: u64,
    pub max_scroll_row: u64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    pub revision: u64,
    pub viewport: Viewport,
    pub items: Vec<LayoutItem>,
    pub virtual_ranges: Vec<VirtualRange>,
    pub scroll_regions: Vec<ScrollRegion>,
}
impl Layout {
    pub fn item(&self, id: &str) -> Option<&LayoutItem> {
        self.items.iter().find(|item| item.id == id)
    }
    /// Later overlay siblings win, with descendants visited after their parents.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<&str> {
        self.items
            .iter()
            .rev()
            .find(|item| item.clip.contains(x, y))
            .map(|item| item.id.as_str())
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutError {
    InvalidViewport,
    MissingNode(String),
    ItemLimit,
    VirtualRowLimit,
}
impl std::fmt::Display for LayoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for LayoutError {}

/// Deterministic bounded layout, rebuilt from retained state after each revision.
/// Coordinates are logical pixels; `clip` is intersected with every ancestor.
pub fn layout(document: &Document, viewport: Viewport) -> Result<Layout, LayoutError> {
    validate_viewport(viewport)?;
    Measurements::new(document, viewport.width)?.arrange(document, viewport)
}

fn validate_viewport(viewport: Viewport) -> Result<(), LayoutError> {
    if [viewport.x, viewport.y, viewport.width, viewport.height]
        .into_iter()
        .any(|v| !v.is_finite() || v.abs() > 1.0e9)
        || viewport.width < 0.0
        || viewport.height < 0.0
    {
        return Err(LayoutError::InvalidViewport);
    }
    Ok(())
}

#[derive(Default)]
struct Children {
    slots: Vec<ChildSlot>,
    extent: f64,
}

struct ChildSlot {
    index: usize,
    start: f64,
    width: f32,
    height: f32,
}

/// Intrinsic sizes and sibling offsets depend on width and document geometry.
/// Logical scrolling only changes placement and clipping.
pub(super) struct Measurements {
    pub width: f32,
    parents: std::collections::HashMap<String, Children>,
}

impl Measurements {
    pub fn new(document: &Document, width: f32) -> Result<Self, LayoutError> {
        validate_viewport(Rect::new(0.0, 0.0, width, 0.0))?;
        let (heights, widths) = measure(document, width)?;
        let mut parents = std::collections::HashMap::new();
        for (&id, &node_width) in &widths {
            let n = document.node(id).expect("measured node");
            if n.children.is_empty() {
                continue;
            }
            let mode = responsive_mode(
                n.style.layout,
                (node_width - 2.0 * n.style.padding).max(0.0),
            );
            let mut children = Children::default();
            let mut cursor = 0.0;
            for (index, key) in n.children.iter().enumerate() {
                let Some(&h) = heights.get(key.as_str()) else {
                    continue;
                };
                let w = widths[key.as_str()];
                children.slots.push(ChildSlot {
                    index,
                    start: cursor,
                    width: w,
                    height: h,
                });
                match mode {
                    LayoutMode::Column => {
                        children.extent = cursor + h as f64;
                        cursor = children.extent + n.style.gap as f64;
                    }
                    LayoutMode::Row | LayoutMode::Strip => {
                        children.extent = children.extent.max(h as f64);
                        cursor += w as f64 + n.style.gap as f64;
                    }
                    LayoutMode::Overlay => children.extent = children.extent.max(h as f64),
                }
            }
            parents.insert(id.to_owned(), children);
        }
        Ok(Self { width, parents })
    }
    pub fn arrange(&self, document: &Document, viewport: Viewport) -> Result<Layout, LayoutError> {
        validate_viewport(viewport)?;
        let mut result = Layout {
            revision: document.revision(),
            viewport,
            items: Vec::new(),
            virtual_ranges: Vec::new(),
            scroll_regions: Vec::new(),
        };
        let mut frame_rows = 0u64;
        let mut pending = vec![(document.root_id(), viewport, viewport, 0u32)];
        while let Some((id, slot, parent_clip, depth)) = pending.pop() {
            let node = document
                .node(id)
                .ok_or_else(|| LayoutError::MissingNode(id.to_owned()))?;
            if node.style.hidden {
                continue;
            }
            let rect = Rect {
                x: slot.x,
                y: slot.y,
                width: node.style.width.unwrap_or(slot.width),
                height: node.style.height.unwrap_or(slot.height),
            };
            let clip = rect.intersection(parent_clip);
            if clip.is_empty() {
                continue;
            }
            if result.items.len() == MAX_LAYOUT_ITEMS {
                return Err(LayoutError::ItemLimit);
            }
            result.items.push(LayoutItem {
                id: id.to_owned(),
                rect,
                clip,
                depth,
            });
            let padding = node.style.padding;
            let header = header_height(node);
            let content = Rect {
                x: rect.x + padding,
                y: rect.y + padding + header,
                width: (rect.width - 2.0 * padding).max(0.0),
                height: (rect.height - 2.0 * padding - header).max(0.0),
            };
            let content_clip = content.intersection(clip);
            if content_clip.is_empty() {
                continue;
            }
            let children = self.parents.get(id);
            let mode = responsive_mode(node.style.layout, content.width);
            let children_extent = children.map_or(0.0, |c| c.extent);
            let mut effective_scroll = node
                .style
                .scroll_y
                .min((children_extent - content.height as f64).max(0.0));
            if let Some(data) = &node.virtual_rows {
                let h = data.row_height as f64;
                let covered_rows = (content.height as f64 / h).ceil() as u64;
                let (max_row, max_offset) = if data.row_count < covered_rows {
                    (0, 0.0)
                } else {
                    let remainder = content.height as f64 % h;
                    (
                        data.row_count.saturating_sub(covered_rows),
                        if remainder == 0.0 { 0.0 } else { h - remainder },
                    )
                };
                let requested_row = node
                    .style
                    .scroll_row
                    .saturating_add((node.style.scroll_y / h).floor() as u64);
                let requested_offset = node.style.scroll_y % h;
                let (scroll_row, scroll) = if requested_row > max_row
                    || (requested_row == max_row && requested_offset > max_offset)
                {
                    (max_row, max_offset)
                } else {
                    (requested_row, requested_offset)
                };
                effective_scroll = scroll;
                result.scroll_regions.push(ScrollRegion {
                    id: id.to_owned(),
                    content_height: data.row_count as f64 * h,
                    viewport_height: content.height,
                    scroll_y: scroll,
                    max_scroll_y: max_offset,
                    scroll_row,
                    max_scroll_row: max_row,
                });
                let first = scroll_row.saturating_add(
                    ((content_clip.y as f64 - content.y as f64 + scroll).max(0.0) / h).floor()
                        as u64,
                );
                let last = scroll_row.saturating_add(
                    ((content_clip.y as f64 + content_clip.height as f64 - content.y as f64
                        + scroll)
                        .max(0.0)
                        / h)
                        .ceil() as u64,
                );
                let start = first
                    .saturating_sub(data.overscan as u64)
                    .min(data.row_count);
                let desired_end = last
                    .saturating_add(data.overscan as u64)
                    .min(data.row_count);
                let end = desired_end.min(start.saturating_add(MAX_VISIBLE_ROWS));
                frame_rows += end - start;
                if frame_rows > MAX_FRAME_ROWS {
                    return Err(LayoutError::VirtualRowLimit);
                }
                result.virtual_ranges.push(VirtualRange {
                    id: id.to_owned(),
                    start,
                    end,
                    row_height: data.row_height,
                    total_rows: data.row_count,
                    offset_y: (content.y as f64 + (start as i128 - scroll_row as i128) as f64 * h
                        - scroll)
                        .clamp(-(f32::MAX as f64), f32::MAX as f64)
                        as f32,
                    truncated: end < desired_end,
                });
            } else if children_extent > content.height as f64 || node.style.scroll_y > 0.0 {
                result.scroll_regions.push(ScrollRegion {
                    id: id.to_owned(),
                    content_height: children_extent,
                    viewport_height: content.height,
                    scroll_y: effective_scroll,
                    max_scroll_y: (children_extent - content.height as f64).max(0.0),
                    scroll_row: 0,
                    max_scroll_row: 0,
                });
            }
            let Some(children) = children else {
                continue;
            };
            let slots = &children.slots;
            // Only column and row siblings have sorted, disjoint axis intervals.
            let visible = match mode {
                LayoutMode::Column => {
                    let y = |s: &ChildSlot| (content.y as f64 + s.start - effective_scroll) as f32;
                    let start = slots.partition_point(|s| {
                        y(s) as f64 + s.height as f64 <= content_clip.y as f64
                    });
                    let end = slots.partition_point(|s| {
                        (y(s) as f64) < content_clip.y as f64 + content_clip.height as f64
                    });
                    &slots[start.min(end)..end]
                }
                LayoutMode::Row | LayoutMode::Strip => {
                    let x = |s: &ChildSlot| (content.x as f64 + s.start) as f32;
                    let start = slots
                        .partition_point(|s| x(s) as f64 + s.width as f64 <= content_clip.x as f64);
                    let end = slots.partition_point(|s| {
                        (x(s) as f64) < content_clip.x as f64 + content_clip.width as f64
                    });
                    &slots[start.min(end)..end]
                }
                LayoutMode::Overlay => slots.as_slice(),
            };
            for s in visible.iter().rev() {
                let key = &node.children[s.index];
                let slot = match mode {
                    LayoutMode::Column => Rect::new(
                        content.x,
                        (content.y as f64 + s.start - effective_scroll) as f32,
                        content.width,
                        s.height,
                    ),
                    LayoutMode::Row | LayoutMode::Strip => Rect::new(
                        (content.x as f64 + s.start) as f32,
                        (content.y as f64 - effective_scroll) as f32,
                        s.width,
                        s.height,
                    ),
                    LayoutMode::Overlay => Rect::new(
                        content.x,
                        (content.y as f64 - effective_scroll) as f32,
                        content.width,
                        content.height.max(s.height),
                    ),
                };
                if !slot.intersection(content_clip).is_empty() {
                    pending.push((key.as_str(), slot, content_clip, depth.saturating_add(1)));
                }
            }
        }
        Ok(result)
    }
}

fn responsive_mode(mode: LayoutMode, width: f32) -> LayoutMode {
    if mode == LayoutMode::Strip {
        LayoutMode::Row
    } else if mode == LayoutMode::Row && width < 480.0 {
        LayoutMode::Column
    } else {
        mode
    }
}

pub(super) fn header_height(node: &crate::ui::model::Node) -> f32 {
    let titled =
        !node.text.is_empty() && matches!(node.kind.as_str(), "card" | "hud" | "page" | "sidebar");
    let column_headers = node.virtual_rows.is_some()
        && matches!(
            node.kind.as_str(),
            "table" | "data_table" | "order_book" | "position_table" | "scoreboard"
        );
    if titled || column_headers { 32.0 } else { 0.0 }
}

/// Widths flow down first, then intrinsic heights flow up. Both passes are iterative.
fn measure(
    document: &Document,
    root_width: f32,
) -> Result<(BTreeMap<&str, f32>, BTreeMap<&str, f32>), LayoutError> {
    let mut widths = BTreeMap::new();
    let mut order = Vec::new();
    let mut pending = vec![(document.root_id(), root_width)];
    while let Some((id, available)) = pending.pop() {
        let node = document
            .node(id)
            .ok_or_else(|| LayoutError::MissingNode(id.to_owned()))?;
        let width = node.style.width.unwrap_or(available);
        widths.insert(id, width);
        order.push(id);
        let content_width = (width - 2.0 * node.style.padding).max(0.0);
        let children: Vec<_> = node
            .children
            .iter()
            .filter_map(|id| document.node(id))
            .filter(|node| !node.style.hidden)
            .collect();
        let auto = children.iter().filter(|n| n.style.width.is_none()).count();
        let fixed: f64 = children
            .iter()
            .filter_map(|n| n.style.width)
            .map(f64::from)
            .sum();
        let row_width = if auto == 0 {
            0.0
        } else {
            ((content_width as f64
                - fixed
                - node.style.gap as f64 * children.len().saturating_sub(1) as f64)
                .max(0.0)
                / auto as f64) as f32
        };
        let child_width = if responsive_mode(node.style.layout, content_width) == LayoutMode::Row {
            row_width
        } else {
            content_width
        };
        pending.extend(
            children
                .into_iter()
                .rev()
                .map(|child| (child.id.as_str(), child_width)),
        );
    }
    let mut heights = BTreeMap::new();
    for id in order.into_iter().rev() {
        let node = document
            .node(id)
            .ok_or_else(|| LayoutError::MissingNode(id.to_owned()))?;
        let content_width = (widths[id] - 2.0 * node.style.padding).max(0.0);
        let children: Vec<_> = node
            .children
            .iter()
            .filter_map(|id| document.node(id))
            .filter(|node| !node.style.hidden)
            .collect();
        let intrinsic = if node.virtual_rows.is_some() {
            240.0
        } else if children.is_empty() {
            match node.kind.as_str() {
                "chart" => 180.0,
                "table" | "data_table" | "order_book" | "position_table" | "scoreboard" => 240.0,
                "textarea" => 112.0,
                "input" | "select" | "combobox" | "date_picker" | "calendar" | "slider"
                | "command" => 64.0,
                "button" | "toggle" | "progress" | "health_bar" => 40.0,
                "heading" => 48.0,
                "stat" | "price_ticker" => 96.0,
                "alert" | "toast" | "empty" => 80.0,
                "minimap" => 160.0,
                "separator" => 1.0,
                "text" | "label" => {
                    let columns = (content_width / 8.0).floor().max(1.0) as usize;
                    24.0 * node
                        .text
                        .chars()
                        .count()
                        .max(1)
                        .div_ceil(columns)
                        .min(100_000) as f32
                }
                _ => 32.0,
            }
        } else if responsive_mode(node.style.layout, content_width) == LayoutMode::Column {
            children
                .iter()
                .map(|n| heights[n.id.as_str()] as f64)
                .sum::<f64>() as f32
                + node.style.gap * children.len().saturating_sub(1) as f32
        } else {
            children
                .iter()
                .map(|n| heights[n.id.as_str()])
                .fold(0.0f32, f32::max)
        };
        heights.insert(
            id,
            node.style
                .height
                .unwrap_or(intrinsic + 2.0 * node.style.padding + header_height(node)),
        );
    }
    Ok((heights, widths))
}
