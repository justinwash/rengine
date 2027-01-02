//! What a node drew last time, kept so an unchanged one is not drawn again.
//!
//! Drawing a UI node means looking up some thirty properties, putting the
//! bindings into them, measuring and laying out its children and placing every
//! glyph. On a busy screen nearly all of that gives the same answer as the
//! frame before. So each node keeps a fingerprint of everything its subtree's
//! picture depends on, and, once it has seen the same one twice running, the
//! vertices: while the fingerprint holds, those are copied in and the subtree
//! is not visited at all. A node that changes every frame is never recorded
//! and pays only for the fingerprint.
//!
//! What goes into a fingerprint is in `SceneWorld2D::bindings_print` and
//! `SceneWorld2D::draw_print`. Anything new that a draw reads from outside the
//! node belongs there too. `RENGINE_RETAINED=check` draws every node anyway and
//! panics when a kept picture differs from the fresh one; `=off` keeps nothing.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;

use super::world2d::NodeHandle2D;
use crate::canvas::Recording;
use crate::Rect;

/// What a subtree reads, worked out once and kept until its nodes change.
#[derive(Debug, Default)]
pub(crate) struct Reads {
    /// The names in every `{name}` under this node, sorted, each once.
    pub(crate) names: Vec<String>,
    /// Those of them a size can depend on: every one but the names only found
    /// where [`never_sizes`] says they cannot matter.
    pub(crate) sizes: Vec<String>,
    /// Something under it moves with the clock.
    pub(crate) timed: bool,
}

/// A kept picture and the click targets that were put down with it.
#[derive(Debug)]
pub(crate) struct Kept {
    pub(crate) picture: Recording,
    pub(crate) clicks: Vec<(NodeHandle2D, Rect)>,
}

/// One node's memory of its last draw. A clone starts with none.
#[derive(Debug, Default)]
pub(crate) struct Retained {
    /// Goes up when a node in the subtree may have been changed.
    pub(crate) nodes_rev: Cell<u64>,
    /// Goes up when a repeater gives an instance in the subtree a new scope.
    pub(crate) scopes_rev: Cell<u64>,
    /// Goes up when such a scope differs in something a size can depend on.
    pub(crate) sizes_rev: Cell<u64>,
    /// What the subtree reads, and the `nodes_rev` that was worked out at.
    pub(crate) reads: RefCell<Option<(u64, Rc<Reads>)>>,
    /// The fingerprints of what sizes depend on and of everything read, and the
    /// number of the draw they were taken in.
    pub(crate) bound: Cell<(u64, Prints)>,
    /// The fingerprint the sizes under this node were measured for.
    pub(crate) measured: Cell<Option<u64>>,
    /// The fingerprint the last draw had.
    pub(crate) drawn: Cell<Option<u64>>,
    pub(crate) kept: RefCell<Option<Kept>>,
}

impl Clone for Retained {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl Retained {
    /// Start afresh at the next draw: this one went another way, or skipped it.
    pub(crate) fn forget(&self) {
        self.drawn.set(None);
        self.kept.take();
    }
}

/// Fingerprints of a subtree and the bindings it reads.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Prints {
    /// Of what the measure pass depends on.
    pub(crate) sizes: u64,
    /// Of everything.
    pub(crate) all: u64,
}

/// A property the measure pass never reads: where a node is pinned, how it is
/// turned, and its colours. What moves on a screen is mostly these.
pub(crate) fn never_sizes(property: &str) -> bool {
    property.starts_with("ui_anchor")
        || property.starts_with("ui_origin")
        || property.starts_with("ui_color")
        || property == "ui_rotation"
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    On,
    Off,
    Check,
}

pub(crate) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("RENGINE_RETAINED").as_deref() {
        Ok("off") => Mode::Off,
        Ok("check") => Mode::Check,
        _ => Mode::On,
    })
}

/// A quick 64-bit hash. Nobody outside chooses what goes into a fingerprint,
/// so it need not resist anyone trying to make two of them meet.
#[derive(Clone, Copy)]
pub(crate) struct Print(u64);

impl Print {
    pub(crate) fn new() -> Self {
        Self(0x9E37_79B9_7F4A_7C15)
    }

    pub(crate) fn add(&mut self, v: u64) {
        let m = u128::from(self.0 ^ v) * 0xA076_1D64_78BD_642F_u128;
        self.0 = (m as u64 ^ (m >> 64) as u64) ^ self.0.rotate_left(23).wrapping_add(v);
    }

    pub(crate) fn add_f32(&mut self, v: f32) {
        self.add(u64::from(v.to_bits()));
    }

    pub(crate) fn add_str(&mut self, s: &str) {
        self.add(s.len() as u64);
        for chunk in s.as_bytes().chunks(8) {
            let mut word = [0; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.add(u64::from_le_bytes(word));
        }
    }

    pub(crate) fn get(self) -> u64 {
        self.0
    }
}
