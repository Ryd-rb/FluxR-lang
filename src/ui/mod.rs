//! Optional retained UI model, bounded layout, and live host adapters.
pub mod catalog;
pub mod chart;
pub mod language;
pub mod layout;
pub mod live;
pub mod mcp;
pub mod model;
#[cfg(all(feature = "ui-native", not(target_arch = "wasm32")))]
pub mod native;
#[cfg(all(feature = "ui-server", not(target_arch = "wasm32")))]
pub mod server;
pub mod theme;
pub mod web;

pub use layout::{
    Layout, LayoutError, LayoutItem, Rect, ScrollRegion, Viewport, VirtualRange, layout,
};
pub use model::{
    ChangeSet, Document, Edit, EditBatch, EditError, LayoutMode, Node, NodePatch, NodeSpec,
    RowEdit, Style, VirtualRows,
};
