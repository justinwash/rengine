//! **Undo and redo** for an editor, by whole snapshots of what it edits.
//!
//! The editor decides what a snapshot is (its points, cells and stamps, cloned)
//! and when a change starts and ends. A *gesture* is one step to undo however
//! many frames it lasts: [`History::begin`] when a press starts, with the state
//! as it was, and [`History::end`] when it is let go. A press that changed
//! nothing leaves no step.

/// Undo and redo by snapshots. `T` is whatever the editor edits, as one value.
#[derive(Clone, Debug)]
pub struct History<T> {
    undo: Vec<T>,
    redo: Vec<T>,
    /// The state when the open gesture began.
    open: Option<T>,
    limit: usize,
}

impl<T: Clone + PartialEq> History<T> {
    /// A history keeping at most `limit` steps to undo; the oldest go first.
    pub fn new(limit: usize) -> Self {
        Self { undo: Vec::new(), redo: Vec::new(), open: None, limit: limit.max(1) }
    }

    /// A gesture starts, from the state `now`. A second call before
    /// [`end`](Self::end) keeps the first state.
    pub fn begin(&mut self, now: &T) {
        if self.open.is_none() {
            self.open = Some(now.clone());
        }
    }

    /// The open gesture ends at the state `now`: one step to undo, if it
    /// changed anything. Returns whether it did. Cheap when no gesture is open.
    pub fn end(&mut self, now: &T) -> bool {
        match self.open.take() {
            Some(before) if before != *now => {
                self.push(before);
                true
            }
            _ => false,
        }
    }

    /// Whether a gesture is open.
    pub fn in_gesture(&self) -> bool {
        self.open.is_some()
    }

    /// One finished change, by the state before it. Clears what could be redone.
    pub fn push(&mut self, before: T) {
        self.undo.push(before);
        if self.undo.len() > self.limit {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// The state to go back to from `now`, if there is one. An open gesture is
    /// ended first, so what it changed is the step undone.
    pub fn undo(&mut self, now: &T) -> Option<T> {
        self.end(now);
        let before = self.undo.pop()?;
        self.redo.push(now.clone());
        Some(before)
    }

    /// The state undone from `now`, to go forward to again.
    pub fn redo(&mut self, now: &T) -> Option<T> {
        self.end(now);
        let after = self.redo.pop()?;
        self.undo.push(now.clone());
        Some(after)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty() || self.open.is_some()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Forget everything: a new document, or one just loaded.
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.open = None;
    }
}

impl<T: Clone + PartialEq> Default for History<T> {
    fn default() -> Self {
        Self::new(200)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gesture_is_one_step_and_an_empty_one_is_none() {
        let mut h = History::new(10);
        let mut v = 1;
        h.begin(&v);
        v = 2;
        h.begin(&v); // mid-drag: keeps the first state
        v = 3;
        assert!(h.end(&v));
        h.begin(&v);
        assert!(!h.end(&v));
        assert_eq!(h.undo(&v), Some(1));
        assert!(!h.can_undo());
    }

    #[test]
    fn undo_then_redo_and_a_new_change_clears_redo() {
        let mut h = History::new(10);
        h.push(1);
        h.push(2);
        let now = 3;
        let back = h.undo(&now).unwrap();
        assert_eq!(back, 2);
        assert_eq!(h.redo(&back), Some(3));
        let back = h.undo(&3).unwrap();
        h.push(back);
        assert!(!h.can_redo());
    }

    #[test]
    fn the_oldest_step_goes_past_the_limit() {
        let mut h = History::new(2);
        for v in 0..5 {
            h.push(v);
        }
        assert_eq!(h.undo(&5), Some(4));
        assert_eq!(h.undo(&4), Some(3));
        assert_eq!(h.undo(&3), None);
    }

    #[test]
    fn undo_mid_gesture_undoes_the_gesture() {
        let mut h = History::new(10);
        h.begin(&1);
        assert_eq!(h.undo(&2), Some(1));
        assert_eq!(h.redo(&1), Some(2));
    }
}
