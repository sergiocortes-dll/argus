//! Split tree of a tab and its geometry in physical pixels.

pub(crate) type PaneId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Axis {
    /// Side by side.
    Horizontal,
    /// Stacked.
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Area {
    pub(crate) fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

#[derive(Debug)]
pub(crate) enum Node {
    Pane(PaneId),
    Split {
        axis: Axis,
        ratio: f32,
        first: Box<Node>,
        second: Box<Node>,
    },
}

impl Node {
    /// Puts `new` next to `target`, splitting its space in half.
    pub(crate) fn split(&mut self, target: PaneId, axis: Axis, new: PaneId) -> bool {
        match self {
            Node::Pane(id) if *id == target => {
                *self = Node::Split {
                    axis,
                    ratio: 0.5,
                    first: Box::new(Node::Pane(target)),
                    second: Box::new(Node::Pane(new)),
                };
                true
            }
            Node::Pane(_) => false,
            Node::Split { first, second, .. } => {
                first.split(target, axis, new) || second.split(target, axis, new)
            }
        }
    }

    /// The tree without `target`; its sibling takes the parent's place.
    pub(crate) fn without(self, target: PaneId) -> Option<Node> {
        match self {
            Node::Pane(id) => (id != target).then_some(Node::Pane(id)),
            Node::Split {
                axis,
                ratio,
                first,
                second,
            } => match (first.without(target), second.without(target)) {
                (Some(first), Some(second)) => Some(Node::Split {
                    axis,
                    ratio,
                    first: Box::new(first),
                    second: Box::new(second),
                }),
                (Some(node), None) | (None, Some(node)) => Some(node),
                (None, None) => None,
            },
        }
    }

    /// Panes in reading order.
    pub(crate) fn panes(&self, out: &mut Vec<PaneId>) {
        match self {
            Node::Pane(id) => out.push(*id),
            Node::Split { first, second, .. } => {
                first.panes(out);
                second.panes(out);
            }
        }
    }

    pub(crate) fn contains(&self, target: PaneId) -> bool {
        match self {
            Node::Pane(id) => *id == target,
            Node::Split { first, second, .. } => first.contains(target) || second.contains(target),
        }
    }

    /// Areas of the panes and of the gaps between them.
    pub(crate) fn layout(
        &self,
        area: Area,
        gap: f32,
        panes: &mut Vec<(PaneId, Area)>,
        gaps: &mut Vec<(Axis, Area)>,
    ) {
        match self {
            Node::Pane(id) => panes.push((*id, area)),
            Node::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let (a, between, b) = split_area(area, *axis, *ratio, gap);
                gaps.push((*axis, between));
                first.layout(a, gap, panes, gaps);
                second.layout(b, gap, panes, gaps);
            }
        }
    }
}

/// Rounded to whole pixels so text stays sharp.
fn split_area(area: Area, axis: Axis, ratio: f32, gap: f32) -> (Area, Area, Area) {
    match axis {
        Axis::Horizontal => {
            let w = ((area.w - gap).max(0.0) * ratio).round();
            let first = Area { w, ..area };
            let between = Area {
                x: area.x + w,
                w: gap,
                ..area
            };
            let second = Area {
                x: area.x + w + gap,
                w: (area.w - w - gap).max(0.0),
                ..area
            };
            (first, between, second)
        }
        Axis::Vertical => {
            let h = ((area.h - gap).max(0.0) * ratio).round();
            let first = Area { h, ..area };
            let between = Area {
                y: area.y + h,
                h: gap,
                ..area
            };
            let second = Area {
                y: area.y + h + gap,
                h: (area.h - h - gap).max(0.0),
                ..area
            };
            (first, between, second)
        }
    }
}

/// Closest pane in `dir` that overlaps `from` on the other axis.
pub(crate) fn neighbor(panes: &[(PaneId, Area)], from: PaneId, dir: Direction) -> Option<PaneId> {
    let (_, a) = panes.iter().find(|(id, _)| *id == from)?;
    panes
        .iter()
        .filter(|(id, _)| *id != from)
        .filter_map(|(id, b)| {
            let (distance, shared) = match dir {
                Direction::Right => (b.x - (a.x + a.w), overlap(a.y, a.h, b.y, b.h)),
                Direction::Left => (a.x - (b.x + b.w), overlap(a.y, a.h, b.y, b.h)),
                Direction::Down => (b.y - (a.y + a.h), overlap(a.x, a.w, b.x, b.w)),
                Direction::Up => (a.y - (b.y + b.h), overlap(a.x, a.w, b.x, b.w)),
            };
            (distance >= -0.5 && shared > 0.0).then_some((*id, distance, shared))
        })
        .min_by(|x, y| x.1.total_cmp(&y.1).then(y.2.total_cmp(&x.2)))
        .map(|(id, ..)| id)
}

fn overlap(a: f32, a_len: f32, b: f32, b_len: f32) -> f32 {
    (a + a_len).min(b + b_len) - a.max(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Area = Area {
        x: 0.0,
        y: 0.0,
        w: 210.0,
        h: 110.0,
    };

    type Laid = (Vec<(PaneId, Area)>, Vec<(Axis, Area)>);

    fn layout(node: &Node) -> Laid {
        let (mut panes, mut gaps) = (Vec::new(), Vec::new());
        node.layout(AREA, 10.0, &mut panes, &mut gaps);
        (panes, gaps)
    }

    /// 1 | 2 on top, 3 below both.
    fn three() -> Node {
        let mut root = Node::Pane(1);
        root.split(1, Axis::Vertical, 3);
        root.split(1, Axis::Horizontal, 2);
        root
    }

    #[test]
    fn split_divides_the_area_around_a_gap() {
        let mut root = Node::Pane(1);
        assert!(root.split(1, Axis::Horizontal, 2));
        let (panes, gaps) = layout(&root);
        assert_eq!(panes[0].1.w, 100.0);
        assert_eq!(panes[1].1.x, 110.0);
        assert_eq!(panes[1].1.w, 100.0);
        assert_eq!(
            gaps,
            vec![(
                Axis::Horizontal,
                Area {
                    x: 100.0,
                    w: 10.0,
                    ..AREA
                }
            )]
        );
        assert!(!root.split(9, Axis::Vertical, 3));
    }

    #[test]
    fn nested_splits_keep_reading_order() {
        let root = three();
        let mut order = Vec::new();
        root.panes(&mut order);
        assert_eq!(order, vec![1, 2, 3]);
        let (panes, _) = layout(&root);
        assert_eq!(
            panes[2].1,
            Area {
                y: 60.0,
                h: 50.0,
                ..AREA
            }
        );
    }

    #[test]
    fn removing_a_pane_gives_its_space_to_the_sibling() {
        let root = three().without(2).unwrap();
        let (panes, _) = layout(&root);
        assert_eq!(panes[0], (1, Area { h: 50.0, ..AREA }));
        assert!(!root.contains(2));
        assert!(Node::Pane(1).without(1).is_none());
    }

    #[test]
    fn neighbors_follow_geometry() {
        let (panes, _) = layout(&three());
        assert_eq!(neighbor(&panes, 1, Direction::Right), Some(2));
        assert_eq!(neighbor(&panes, 2, Direction::Left), Some(1));
        assert_eq!(neighbor(&panes, 2, Direction::Down), Some(3));
        assert_eq!(neighbor(&panes, 3, Direction::Up), Some(1));
        assert_eq!(neighbor(&panes, 1, Direction::Left), None);
    }
}
