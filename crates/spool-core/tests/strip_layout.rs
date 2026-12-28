use spool_core::{
    ColumnWidth, Direction, Focus, FocusMode, LayoutSettings, Rect, Slot, Strip, WindowId,
};

fn strip(ids: &[u64], focused: usize) -> Strip {
    let mut s = Strip::new();
    ids.iter().for_each(|&id| {
        s.insert(
            WindowId(id),
            ColumnWidth::Fraction(0.5),
            Slot::End,
            Focus::Keep,
        )
    });
    s.focus_column(focused);
    s
}

fn ids(s: &Strip) -> Vec<Vec<u64>> {
    s.columns()
        .iter()
        .map(|c| c.windows().iter().map(|w| w.0).collect())
        .collect()
}

const AREA: Rect = Rect::new(0.0, 25.0, 1000.0, 800.0);
const EDGE: LayoutSettings = LayoutSettings {
    gap: 10.0,
    padding: 0.0,
    focus_mode: FocusMode::Edge,
};

#[test]
fn new_window_opens_right_of_focus_and_takes_it() {
    let mut s = strip(&[1, 2, 3], 0);
    s.insert(
        WindowId(9),
        ColumnWidth::Fraction(0.5),
        Slot::AfterFocused,
        Focus::Take,
    );
    assert_eq!(ids(&s), [[1], [9], [2], [3]]);
    assert_eq!(s.focused_window(), Some(WindowId(9)));
}

#[test]
fn closing_focused_column_focuses_left_neighbour() {
    let mut s = strip(&[1, 2, 3], 1);
    assert!(s.remove(WindowId(2)));
    assert_eq!(s.focused_window(), Some(WindowId(1)));

    let mut s = strip(&[1, 2, 3], 0);
    s.remove(WindowId(1));
    assert_eq!(s.focused_window(), Some(WindowId(2)));

    let mut s = strip(&[1, 2, 3], 2);
    s.remove(WindowId(1));
    assert_eq!(s.focused_window(), Some(WindowId(3)));
}

#[test]
fn focus_stops_at_the_ends() {
    let mut s = strip(&[1, 2, 3], 0);
    assert!(!s.focus_left());
    assert!(s.focus_last());
    assert!(!s.focus_right());
    assert_eq!(s.focused_window(), Some(WindowId(3)));
}

#[test]
fn moving_a_column_carries_focus() {
    let mut s = strip(&[1, 2, 3], 0);
    assert!(s.move_column_right());
    assert_eq!(ids(&s), [[2], [1], [3]]);
    assert_eq!(s.focused_window(), Some(WindowId(1)));
    assert!(s.move_column_left());
    assert!(!s.move_column_left());
}

#[test]
fn stacking_and_unstacking_round_trips() {
    let mut s = strip(&[1, 2, 3], 1);
    assert!(s.consume_into_left());
    assert_eq!(ids(&s), vec![vec![1, 2], vec![3]]);
    assert_eq!(s.focused_window(), Some(WindowId(2)));

    assert!(s.focus_up());
    assert!(!s.focus_up());
    assert!(s.move_window_down());
    assert_eq!(ids(&s), vec![vec![2, 1], vec![3]]);

    assert!(s.expel());
    assert_eq!(ids(&s), [[2], [1], [3]]);
    assert_eq!(s.focused_window(), Some(WindowId(1)));
    assert!(!s.expel());
}

#[test]
fn full_width_toggles_back_to_previous_width() {
    let mut s = strip(&[1], 0);
    s.set_focused_width(ColumnWidth::Pixels(400.0));
    s.toggle_full_width();
    assert_eq!(s.columns()[0].width(), ColumnWidth::Fraction(1.0));
    s.toggle_full_width();
    assert_eq!(s.columns()[0].width(), ColumnWidth::Pixels(400.0));
}

#[test]
fn two_halves_fill_the_screen_with_one_gap() {
    let s = strip(&[1, 2], 0);
    let frames: Vec<Rect> = s.placements(&AREA, &EDGE).iter().map(|p| p.frame).collect();
    assert_eq!(
        frames,
        [
            Rect::new(0.0, 25.0, 495.0, 800.0),
            Rect::new(505.0, 25.0, 495.0, 800.0)
        ]
    );
}

#[test]
fn padding_insets_everything() {
    let mut s = strip(&[1], 0);
    s.set_focused_width(ColumnWidth::Fraction(1.0));
    let settings = LayoutSettings {
        padding: 20.0,
        ..EDGE
    };
    assert_eq!(
        s.placements(&AREA, &settings)[0].frame,
        Rect::new(20.0, 45.0, 960.0, 760.0)
    );
}

#[test]
fn edge_mode_scrolls_just_enough() {
    let mut s = strip(&[1, 2, 3], 2);
    s.reveal(&AREA, &EDGE);
    assert_eq!(s.viewport_x, 505.0);
    let p = s.placements(&AREA, &EDGE);
    assert_eq!(
        p.iter().map(|p| p.visible).collect::<Vec<_>>(),
        [false, true, true]
    );
    assert_eq!(p[2].frame.max_x(), 1000.0);

    // Focusing a visible column doesn't scroll.
    s.focus_column(1);
    s.reveal(&AREA, &EDGE);
    assert_eq!(s.viewport_x, 505.0);

    s.focus_first();
    s.reveal(&AREA, &EDGE);
    assert_eq!(s.viewport_x, 0.0);
}

#[test]
fn edge_mode_closes_empty_space() {
    let mut s = strip(&[1, 2], 1);
    s.viewport_x = 700.0; // as if columns on the right had just closed
    s.reveal(&AREA, &EDGE);
    assert_eq!(s.viewport_x, 0.0);
}

#[test]
fn center_mode_centres_focus() {
    let mut s = strip(&[1, 2, 3], 1);
    s.reveal(
        &AREA,
        &LayoutSettings {
            focus_mode: FocusMode::Center,
            ..EDGE
        },
    );
    // Column 1 spans 505..1000, centre 752.5; the viewport's centre is 500.
    assert_eq!(s.viewport_x, 252.5);
}

#[test]
fn stacked_windows_split_the_height() {
    let mut s = strip(&[1, 2], 1);
    s.consume_into_left();
    let frames: Vec<Rect> = s.placements(&AREA, &EDGE).iter().map(|p| p.frame).collect();
    assert_eq!(
        frames,
        [
            Rect::new(0.0, 25.0, 495.0, 395.0),
            Rect::new(0.0, 430.0, 495.0, 395.0)
        ]
    );
}

#[test]
fn width_presets_cycle_and_wrap() {
    let presets = [1.0 / 3.0, 0.5, 2.0 / 3.0];
    let next = |w: ColumnWidth, d| w.cycled(&presets, 1000.0, 10.0, d);
    assert_eq!(
        next(ColumnWidth::Fraction(0.5), Direction::Forward),
        ColumnWidth::Fraction(2.0 / 3.0)
    );
    assert_eq!(
        next(ColumnWidth::Fraction(2.0 / 3.0), Direction::Forward),
        ColumnWidth::Fraction(1.0 / 3.0)
    );
    assert_eq!(
        next(ColumnWidth::Pixels(400.0), Direction::Forward),
        ColumnWidth::Fraction(0.5)
    );
    assert_eq!(
        next(ColumnWidth::Fraction(0.5), Direction::Backward),
        ColumnWidth::Fraction(1.0 / 3.0)
    );
    assert_eq!(
        next(ColumnWidth::Fraction(1.0 / 3.0), Direction::Backward),
        ColumnWidth::Fraction(2.0 / 3.0)
    );
}

#[test]
fn pixel_widths_never_exceed_the_viewport() {
    assert_eq!(ColumnWidth::Pixels(5000.0).pixels(1000.0, 10.0), 1000.0);
    assert_eq!(ColumnWidth::Pixels(300.0).pixels(1000.0, 10.0), 300.0);
}

#[test]
fn nearest_column_to_centre() {
    let mut s = strip(&[1, 2, 3], 0);
    s.viewport_x = 600.0;
    assert_eq!(s.nearest_column_to_center(&AREA, &EDGE), Some(2));
    s.viewport_x = 250.0;
    assert_eq!(s.nearest_column_to_center(&AREA, &EDGE), Some(1));
    assert_eq!(Strip::new().nearest_column_to_center(&AREA, &EDGE), None);
}
