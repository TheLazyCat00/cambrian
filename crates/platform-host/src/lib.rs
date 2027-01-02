//! The host side of the app platform: runs an app's WebAssembly component and
//! holds the UI tree the app describes.
//!
//! Apps run in a process of their own, apart from the browser ([`process`]),
//! which the browser talks to over a socket ([`ipc`]). Inside it each app
//! runs on its own thread ([`start`]). It cannot touch anything but
//! the interface in `wit/ui.wit`, plus random numbers. What it prints goes to
//! the developer tools and the environment exists but is empty, because
//! language runtimes touch them as they start; every other import, the rest of WASI included, stops the
//! app when called. Its changes arrive as batches of
//! [`Mutation`]s, one batch per commit, to be applied to a [`Tree`].

pub mod code;
mod debug;
mod files;
pub mod headless;
pub mod ipc;
mod island;
pub mod movable;
pub mod process;
mod profile;
pub mod replay;
mod runtime;
mod symbols;

pub use debug::MEMORY_SHOWN;
pub use platform_core::{address, document, storage, tools, tree};
pub use profile::{Profile, ProfileFrame};
pub use runtime::{
    Answer, AppHandle, AppHost, AppUpdate, Breakpoint, CallCost, DebugCommand, FUEL_PER_CALL,
    Frame, MAX_MEMORY, MemoryPart, Moved, Pause, Question, Rendered, Starting, Startup, StepKind,
    TIME_PER_CALL, Voice, render, start, start_as, start_debugging, start_debugging_with,
    start_from_session, start_replaying,
};
pub use tree::{
    MAX_DRAW_COMMANDS, MAX_NODES, MAX_PATH_SEGMENTS, Mutation, Node, NodeId, ROOT, Tree, TreeError,
    kind_of,
};

pub use platform_core::{Method, Request, Response};

/// The types of `wit/ui.wit`.
pub use platform_core::{
    Align, Animation, Color, Cursor, Direction, DrawCommand, Edges, Event, EventKind, FilledPath,
    InteractionState, Justify, KeyPress, Keyframe, Length, NodeKind, PathSegment, Point, Rectangle,
    Role, Semantics, Size, StrokedPath, StyleProp, TextAlign, TextLine,
};
