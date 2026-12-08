//! Topology edits that move one tile between columns.

use maverick_core::types::{Column, Dir, ViewId, Workspace};

fn view() -> Workspace {
    let mut ws = Workspace::new(ViewId::new(0));
    for (windows, weight) in [(vec![1], 0.7), (vec![2, 3], 0.3), (vec![4], 0.6)] {
        let mut col = Column::new(weight);
        col.windows = windows;
        ws.columns.push(col);
    }
    ws
}

#[test]
fn consume_is_individual_and_preserves_survivors() {
    let mut ws = view();
    assert!(ws.consume_window(4, Dir::Left));
    assert_eq!(ws.columns.len(), 2);
    assert_eq!(ws.columns[1].windows, vec![2, 4, 3]);
    assert_eq!(ws.columns[0].weight, 0.7);
    assert_eq!(ws.columns[1].weight, 0.3);
    assert_eq!(ws.focused_win(), Some(4));
    assert!(ws.consume_window(4, Dir::Left));
    assert_eq!(ws.columns[1].windows, vec![2, 3]);
    assert_eq!(ws.columns[1].weight, 0.3);
}

#[test]
fn right_consume_repairs_shift_and_does_not_wrap() {
    let mut ws = view();
    assert!(!ws.consume_window(1, Dir::Left));
    assert!(ws.consume_window(1, Dir::Right));
    assert_eq!(ws.columns[0].windows, vec![2, 1, 3]);
    assert_eq!(ws.columns[0].weight, 0.3);
    assert!(!ws.consume_window(4, Dir::Right));
    assert!(!ws.consume_window(999, Dir::Left));
}

#[test]
fn expel_uses_configured_width_in_both_directions() {
    for dir in [Dir::Left, Dir::Right] {
        let mut ws = view();
        assert!(!ws.expel_window(1, dir, 0.4));
        assert!(ws.expel_window(3, dir, 0.4));
        let (ci, _) = ws.index_of_window(3).unwrap();
        assert_eq!(ci, if dir == Dir::Left { 1 } else { 2 });
        assert_eq!(ws.columns[ci].weight, 0.4);
        let (source, _) = ws.index_of_window(2).unwrap();
        assert_eq!(ws.columns[source].weight, 0.3);
        assert_eq!(ws.focused_win(), Some(3));
    }
}

#[test]
fn a_topology_edit_leaves_the_overview_image() {
    let mut ws = view();
    ws.overview = true;
    ws.overview_scale = 0.5;
    ws.overview_rects.insert(4, (Default::default(), 2));
    assert!(ws.expel_window(3, Dir::Right, 0.4));
    assert!(!ws.overview);
    assert_eq!(ws.overview_scale, 1.0);
    assert!(ws.overview_rects.is_empty());
}
