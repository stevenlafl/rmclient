//! The scene's action stack (SceneActionStack, scene +0x368; docs/traces/selection.md section
//! 4): every edit of a page's scene is a reversible action pushed here, and Undo and Redo walk
//! it. The stack does not know what it edits: `T` is the page's editable scene
//! (crate::sceneedit::PageScene for the selection tool; root-text edits can be actions on the
//! same type), so any feature that edits a page joins the same history by implementing
//! [`Edit`] and calling [`Stack::push`].
//!
//! Interface:
//! - [`Stack::push`] (stack::push FUN_1408f3c70): runs the action's redo, then offers it to the
//!   top action's [`Edit::merge`] ("action combined into previous") or pushes it, and empties
//!   the redo list.
//! - [`Stack::push_and_merge`] (pushAndMerge, the paste's MergeWithPreviousAction): the same, but
//!   the action always joins the top one, which then undoes both.
//! - [`Stack::undo`] / [`Stack::redo`] (stack::undo, stack::redo): run the top action's undo or
//!   redo and move it to the other list; false with nothing there ("not available!").
//! - [`Stack::undo_available`] / [`Stack::redo_available`] and [`Stack::take_changed`]: the
//!   availability SceneController exposes as undoAvailable / redoAvailable, and whether it
//!   changed since last asked (undoAvailableChanged / redoAvailableChanged, which
//!   HwcNotificationBar's hwcFullPage listens to).
//! - [`Stack::clear`] (stack::clear FUN_1408f2ee0).
//! - [`Stack::mark`] and [`Stack::fold`] (FUN_140a4f2f0 / FUN_140a4f300, FUN_1408f3920
//!   "stack::merge count="): the entries pushed since the mark, when two or more, become one
//!   SceneMacroAction; an action the top entry absorbed adds no entry.
//!
//! Every call that ran an action reports it, so the caller can do what the stack's changed()
//! does in the app: defer the page's store and thumbnail (onModifiedPageId, document-open.md 4).

/// A reversible edit of `T`. `redo` is called once when the action is pushed (the app's first
/// redo) and again after each undo.
pub trait Edit<T> {
    fn redo(&mut self, target: &mut T);
    fn undo(&mut self, target: &mut T);
    /// Absorb `next`, pushed right after this one; true when it did (the app's vtable +0x20).
    /// The default joins nothing, as the scene's CRDT actions do (FUN_14043a970 returns 0).
    fn merge(&mut self, _next: &mut Box<dyn Edit<T>>) -> bool {
        false
    }
    /// A name for the log.
    fn name(&self) -> &'static str;
    /// The action as Any, for a merge that needs the other action's own type.
    fn as_any(&mut self) -> Option<&mut dyn std::any::Any> {
        None
    }
}

/// A SceneMacroAction: actions undone in reverse and redone in order as one entry (pushAndMerge,
/// the fold). Its merge is its last action's (FUN_1408f2f90).
struct Macro<T> {
    items: Vec<Box<dyn Edit<T>>>,
}

impl<T> Edit<T> for Macro<T> {
    fn redo(&mut self, t: &mut T) {
        for a in &mut self.items {
            a.redo(t);
        }
    }
    fn undo(&mut self, t: &mut T) {
        for a in self.items.iter_mut().rev() {
            a.undo(t);
        }
    }
    fn merge(&mut self, next: &mut Box<dyn Edit<T>>) -> bool {
        self.items.last_mut().is_some_and(|a| a.merge(next))
    }
    fn name(&self) -> &'static str {
        "macro"
    }
}

pub struct Stack<T> {
    undo: Vec<Box<dyn Edit<T>>>,
    redo: Vec<Box<dyn Edit<T>>>,
    /// (undoAvailable, redoAvailable) when last reported.
    reported: (bool, bool),
}

impl<T> Default for Stack<T> {
    fn default() -> Self {
        Stack { undo: Vec::new(), redo: Vec::new(), reported: (false, false) }
    }
}

impl<T: 'static> Stack<T> {
    pub fn new() -> Self {
        Self::default()
    }

    /// stack::push: redo, then merge into the top action or push; the redo list is emptied.
    pub fn push(&mut self, mut action: Box<dyn Edit<T>>, target: &mut T) {
        log::debug!("stack::push {}", action.name());
        action.redo(target);
        if let Some(top) = self.undo.last_mut()
            && top.merge(&mut action)
        {
            log::debug!("action combined into previous");
        } else {
            self.undo.push(action);
        }
        self.redo.clear();
    }

    /// stack::pushAndMerge: redo, then join the top action so one undo reverts both. With an
    /// empty stack it is a plain push.
    pub fn push_and_merge(&mut self, mut action: Box<dyn Edit<T>>, target: &mut T) {
        log::debug!("stack::pushAndMerge {}", action.name());
        action.redo(target);
        match self.undo.pop() {
            Some(first) => self.undo.push(Box::new(Macro { items: vec![first, action] })),
            None => self.undo.push(action),
        }
        self.redo.clear();
    }

    /// FUN_140a4f2f0: the depth to fold back to.
    pub fn mark(&self) -> usize {
        self.undo.len()
    }

    /// FUN_140a4f300 -> FUN_1408f3920: two or more entries pushed since `mark` become one.
    pub fn fold(&mut self, mark: usize) {
        if self.undo.len() >= mark + 2 {
            log::debug!("stack::merge count={}", self.undo.len() - mark);
            let items = self.undo.split_off(mark);
            self.undo.push(Box::new(Macro { items }));
        }
    }

    /// FUN_1408f3920(stack, n) itself: the top `n` entries (all of them when fewer) become one.
    pub fn fold_top(&mut self, n: usize) {
        self.fold(self.undo.len().saturating_sub(n));
    }

    /// stack::undo. False when there is nothing to undo ("stack::undo, not available!").
    pub fn undo(&mut self, target: &mut T) -> bool {
        let Some(mut a) = self.undo.pop() else {
            log::debug!("stack::undo, not available!");
            return false;
        };
        log::debug!("stack::undo {}", a.name());
        a.undo(target);
        self.redo.push(a);
        true
    }

    /// stack::redo. False when there is nothing to redo.
    pub fn redo(&mut self, target: &mut T) -> bool {
        let Some(mut a) = self.redo.pop() else {
            log::debug!("stack::redo, not available!");
            return false;
        };
        log::debug!("stack::redo {}", a.name());
        a.redo(target);
        self.undo.push(a);
        true
    }

    /// stack::clear.
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    pub fn undo_available(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn redo_available(&self) -> bool {
        !self.redo.is_empty()
    }

    /// The availability, when it differs from what this last returned (the controller's
    /// undoAvailableChanged and redoAvailableChanged).
    pub fn take_changed(&mut self) -> Option<(bool, bool)> {
        let now = (self.undo_available(), self.redo_available());
        (now != self.reported).then(|| {
            self.reported = now;
            now
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Add(i32);
    impl Edit<Vec<i32>> for Add {
        fn redo(&mut self, t: &mut Vec<i32>) {
            t.push(self.0);
        }
        fn undo(&mut self, t: &mut Vec<i32>) {
            assert_eq!(t.pop(), Some(self.0));
        }
        fn name(&self) -> &'static str {
            "add"
        }
    }

    #[test]
    fn push_undo_redo_and_availability() {
        let mut s = Stack::new();
        let mut v = Vec::new();
        assert_eq!(s.take_changed(), None);
        s.push(Box::new(Add(1)), &mut v);
        s.push(Box::new(Add(2)), &mut v);
        assert_eq!(v, [1, 2]);
        assert_eq!(s.take_changed(), Some((true, false)));
        assert!(s.undo(&mut v));
        assert_eq!(v, [1]);
        assert_eq!(s.take_changed(), Some((true, true)));
        assert!(s.redo(&mut v));
        assert_eq!(v, [1, 2]);
        assert!(!s.redo(&mut v), "nothing to redo");
        // A new push empties the redo list.
        s.undo(&mut v);
        s.push(Box::new(Add(3)), &mut v);
        assert!(!s.redo_available());
        assert_eq!(v, [1, 3]);
        s.undo(&mut v);
        s.undo(&mut v);
        assert!(!s.undo(&mut v));
        assert!(v.is_empty());
        assert_eq!(s.take_changed(), Some((false, true)));
    }

    #[test]
    fn fold_makes_one_entry() {
        let mut s = Stack::new();
        let mut v = Vec::new();
        s.push(Box::new(Add(1)), &mut v);
        let m = s.mark();
        s.push(Box::new(Add(2)), &mut v);
        s.push(Box::new(Add(3)), &mut v);
        s.fold(m);
        s.undo(&mut v);
        assert_eq!(v, [1]);
        // One new entry is left as it is.
        let m = s.mark();
        s.push(Box::new(Add(4)), &mut v);
        s.fold(m);
        s.undo(&mut v);
        assert_eq!(v, [1]);
    }

    #[test]
    fn push_and_merge_undoes_both() {
        let mut s = Stack::new();
        let mut v = Vec::new();
        s.push(Box::new(Add(1)), &mut v);
        s.push_and_merge(Box::new(Add(2)), &mut v);
        assert_eq!(v, [1, 2]);
        s.undo(&mut v);
        assert!(v.is_empty());
        assert!(!s.undo_available());
        s.redo(&mut v);
        assert_eq!(v, [1, 2]);
    }
}
