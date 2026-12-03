//! Tabs, each a split tree of panes, and which pane has focus.

use std::collections::HashMap;

use crate::layout::{Axis, Node, PaneId};

pub(crate) struct Tab {
    pub root: Node,
    pub focused: PaneId,
}

impl Tab {
    pub(crate) fn panes(&self) -> Vec<PaneId> {
        let mut out = Vec::new();
        self.root.panes(&mut out);
        out
    }
}

pub(crate) struct Workspace<P> {
    panes: HashMap<PaneId, P>,
    tabs: Vec<Tab>,
    active: usize,
    last_id: PaneId,
}

impl<P> Workspace<P> {
    pub(crate) fn new() -> Self {
        Self {
            panes: HashMap::new(),
            tabs: Vec::new(),
            active: 0,
            last_id: 0,
        }
    }

    /// Ids are reserved before the pane exists, since its shell reports events with it.
    pub(crate) fn reserve_id(&mut self) -> PaneId {
        self.last_id += 1;
        self.last_id
    }

    pub(crate) fn add_tab(&mut self, id: PaneId, pane: P) {
        self.panes.insert(id, pane);
        self.tabs.push(Tab {
            root: Node::Pane(id),
            focused: id,
        });
        self.active = self.tabs.len() - 1;
    }

    /// Splits the focused pane of the active tab and focuses the new one.
    pub(crate) fn split(&mut self, axis: Axis, id: PaneId, pane: P) -> bool {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return false;
        };
        if !tab.root.split(tab.focused, axis, id) {
            return false;
        }
        tab.focused = id;
        self.panes.insert(id, pane);
        true
    }

    /// Removes a pane; an emptied tab closes and focus moves to the pane that took its place.
    pub(crate) fn remove(&mut self, id: PaneId) -> Option<P> {
        let pane = self.panes.remove(&id)?;
        let Some(index) = self.tabs.iter().position(|t| t.root.contains(id)) else {
            return Some(pane);
        };
        let tab = &mut self.tabs[index];
        let mut order = tab.panes();
        let root = std::mem::replace(&mut tab.root, Node::Pane(id));
        match root.without(id) {
            Some(root) => {
                tab.root = root;
                if tab.focused == id {
                    let position = order.iter().position(|p| *p == id).unwrap_or(0);
                    order.remove(position);
                    tab.focused = order[position.min(order.len() - 1)];
                }
            }
            None => {
                self.tabs.remove(index);
                if index < self.active || self.active >= self.tabs.len() {
                    self.active = self.active.saturating_sub(1);
                }
            }
        }
        Some(pane)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub(crate) fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub(crate) fn active_index(&self) -> usize {
        self.active
    }

    pub(crate) fn active_tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    pub(crate) fn focused(&self) -> Option<PaneId> {
        self.active_tab().map(|t| t.focused)
    }

    pub(crate) fn pane(&self, id: PaneId) -> Option<&P> {
        self.panes.get(&id)
    }

    pub(crate) fn pane_mut(&mut self, id: PaneId) -> Option<&mut P> {
        self.panes.get_mut(&id)
    }

    pub(crate) fn panes_mut(&mut self) -> impl Iterator<Item = &mut P> {
        self.panes.values_mut()
    }

    pub(crate) fn focused_pane_mut(&mut self) -> Option<&mut P> {
        let id = self.focused()?;
        self.panes.get_mut(&id)
    }

    pub(crate) fn select(&mut self, index: usize) -> bool {
        let changed = index < self.tabs.len() && index != self.active;
        if changed {
            self.active = index;
        }
        changed
    }

    /// Next (`1`) or previous (`-1`) tab, wrapping around.
    pub(crate) fn cycle(&mut self, step: isize) -> bool {
        let len = self.tabs.len() as isize;
        if len < 2 {
            return false;
        }
        let index = (self.active as isize + step).rem_euclid(len) as usize;
        self.select(index)
    }

    /// Focuses a pane of the active tab.
    pub(crate) fn focus(&mut self, id: PaneId) -> bool {
        match self.tabs.get_mut(self.active) {
            Some(tab) if tab.focused != id && tab.root.contains(id) => {
                tab.focused = id;
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(tabs: usize) -> Workspace<&'static str> {
        let mut ws = Workspace::new();
        for _ in 0..tabs {
            let id = ws.reserve_id();
            ws.add_tab(id, "pane");
        }
        ws
    }

    #[test]
    fn new_tabs_become_active() {
        let ws = workspace(3);
        assert_eq!(ws.active_index(), 2);
        assert_eq!(ws.focused(), Some(3));
    }

    #[test]
    fn split_focuses_the_new_pane_and_close_returns_focus() {
        let mut ws = workspace(1);
        let id = ws.reserve_id();
        assert!(ws.split(Axis::Horizontal, id, "right"));
        assert_eq!(ws.focused(), Some(2));
        assert_eq!(ws.remove(2), Some("right"));
        assert_eq!(ws.focused(), Some(1));
        assert_eq!(ws.tabs().len(), 1);
    }

    #[test]
    fn closing_the_last_pane_closes_its_tab() {
        let mut ws = workspace(3);
        ws.select(1);
        ws.remove(2);
        assert_eq!(ws.tabs().len(), 2);
        assert_eq!(ws.focused(), Some(3));
        ws.remove(3);
        assert_eq!(ws.focused(), Some(1));
        ws.remove(1);
        assert!(ws.is_empty());
    }

    #[test]
    fn closing_an_earlier_tab_keeps_the_active_one() {
        let mut ws = workspace(3);
        ws.remove(1);
        assert_eq!(ws.focused(), Some(3));
    }

    #[test]
    fn cycle_wraps_around() {
        let mut ws = workspace(3);
        assert!(ws.cycle(1));
        assert_eq!(ws.active_index(), 0);
        assert!(ws.cycle(-1));
        assert_eq!(ws.active_index(), 2);
        assert!(!workspace(1).cycle(1));
    }

    #[test]
    fn focus_only_moves_within_the_active_tab() {
        let mut ws = workspace(2);
        assert!(!ws.focus(1));
        let id = ws.reserve_id();
        ws.split(Axis::Vertical, id, "below");
        assert!(ws.focus(2));
        assert!(!ws.focus(2));
    }
}
