//! Platform-independent core of Spool, a scrolling tiling window manager.
//!
//! Windows live in an endless horizontal [`Strip`] of columns, one strip per
//! display; the screen is a viewport that scrolls along it. The [`Engine`] keeps
//! real windows in step with the strips through a [`Platform`] implementation, and
//! everything here is plain data, so it is tested without a window system.
//!
//! ```
//! use spool_core::{ColumnWidth, Focus, FocusMode, LayoutSettings, Rect, Slot, Strip, WindowId};
//!
//! let mut strip = Strip::new();
//! for id in 1..=3 {
//!     strip.insert(WindowId(id), ColumnWidth::Fraction(0.5), Slot::End, Focus::Keep);
//! }
//! strip.focus_last();
//!
//! let screen = Rect::new(0.0, 0.0, 1000.0, 800.0);
//! let settings = LayoutSettings { gap: 10.0, padding: 0.0, focus_mode: FocusMode::Edge };
//! strip.reveal(&screen, &settings);
//!
//! let placements = strip.placements(&screen, &settings);
//! // The first column scrolled out of view; the last one is flush with the right edge.
//! assert!(!placements[0].visible);
//! assert_eq!(placements[2].frame.max_x(), 1000.0);
//! ```

mod command;
mod config;
mod engine;
mod geometry;
mod keys;
mod layout;
mod session;
mod strip;

pub use command::{ColumnNumber, Command, Section};
pub use config::{AppRule, Config, ConfigError, DEFAULT_CONFIG, DisplayRule, LayoutColumn};
pub use engine::{
    Animation, Engine, Event, FocusedWindow, ListedWindow, Overview, OverviewColumn,
    OverviewWindow, Pin, Platform, Resize, Scope, Status, WindowInfo, WindowKind, WindowMove,
    WindowPlace, WorkspaceRow, Workspaces,
};
pub use geometry::{AppId, Display, DisplayId, Point, Rect, Size, WindowId};
pub use keys::{Key, KeyCombo, Modifiers};
pub use layout::{Direction, FocusMode, LayoutSettings, Placement, Span};
pub use session::{Session, SessionColumn, SessionDisplay, SessionWindow, SessionWorkspace};
pub use strip::{Column, ColumnWidth, Focus, Slot, Strip};
