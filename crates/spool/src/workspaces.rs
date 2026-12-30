//! The workspaces overview (`ctrl+alt+shift+o`): every workspace of the
//! display as a row of window cards, top to bottom like the workspaces
//! themselves. The one on screen is large and lit; the others smaller and
//! dimmer. ↑/↓ switch workspace while it's open, a click goes to a window.

use spool_core::{Rect, WindowId, Workspaces};

use crate::minimap::{Align, BACKDROP, Look, Rgb, Rgba, TEXT, label, tidy_title, tile};
use crate::scene::{Clicks, Lines, Scene, Weight};

const WHITE: Rgb = Rgb(0xff, 0xff, 0xff);

/// The panel for `all`, with each window's title from `title_of`.
pub fn scene(
    all: &Workspaces,
    mut title_of: impl FnMut(WindowId) -> Option<String>,
    k: f64,
) -> Scene {
    let area = all.area;
    let (pad, header, number_w, row_gap, inset) =
        (24.0 * k, 40.0 * k, 52.0 * k, 12.0 * k, 12.0 * k);
    let n = all.rows.len().max(1);
    let others = f64::from(u32::try_from(n - 1).unwrap_or(0));
    let width = (1500.0 * k).min(area.width * 0.9);
    // The current row's cards, then the others' at 0.7 of that, to fit.
    let room =
        area.height * 0.88 - 2.0 * pad - header - others * row_gap - 2.0 * inset * (others + 1.0);
    let big = (room / (1.0 + 0.7 * others)).min(220.0 * k).max(40.0 * k);
    let small = (big * 0.7).min(150.0 * k);
    let card_h = |row: usize| if row == all.current { big } else { small };
    let rows_h: f64 = (0..n).map(|r| card_h(r) + 2.0 * inset).sum::<f64>() + others * row_gap;
    let height = 2.0 * pad + header + rows_h;
    let frame = Rect::new(
        area.x + (area.width - width) / 2.0,
        area.y + (area.height - height) / 2.0,
        width,
        height,
    );
    let mut scene = Scene::new(frame, 20.0 * k, Clicks::Take, k);
    let one = Lines::One;
    let hint = Rgba::new(TEXT, 0.6);
    scene.text(
        Rect::new(pad, pad, width / 2.0, header - 10.0 * k),
        "Workspaces",
        15.0 * k,
        Weight::Semibold,
        Rgba::new(TEXT, 1.0),
        BACKDROP,
        Align::Left,
        one,
    );
    scene.text(
        Rect::new(width / 2.0, pad, width / 2.0 - pad, header - 10.0 * k),
        "↑ ↓ switch · click a window to go there · esc close",
        11.0 * k,
        Weight::Regular,
        hint,
        BACKDROP,
        Align::Right,
        one,
    );

    let row_x = pad + number_w;
    let row_w = width - pad - row_x;
    let mut y = pad + header;
    for (r, row) in all.rows.iter().enumerate() {
        let current = r == all.current;
        let h = card_h(r) + 2.0 * inset;
        let band = Rect::new(row_x, y, row_w, h);
        let under = if current {
            scene.edged(
                band,
                Rgba::new(WHITE, 0.08),
                (Rgba::new(WHITE, 0.16), 1.0),
                BACKDROP,
                14.0 * k,
            )
        } else {
            scene.shape(band, Rgba::new(WHITE, 0.04), BACKDROP, 14.0 * k)
        };
        let (size, alpha) = if current { (24.0, 1.0) } else { (18.0, 0.5) };
        scene.text(
            Rect::new(pad, y, number_w - 12.0 * k, h),
            format!("{}", r + 1),
            size * k,
            Weight::Semibold,
            Rgba::new(TEXT, alpha),
            BACKDROP,
            Align::Center,
            one,
        );
        let inner = Rect::new(row_x + inset, y + inset, row_w - 2.0 * inset, card_h(r));
        if row.columns.is_empty() {
            let blank = scene.edged(
                inner,
                Rgba::new(WHITE, 0.02),
                (Rgba::new(WHITE, 0.14), 1.0),
                under,
                10.0 * k,
            );
            scene.text(
                inner,
                "Empty · new windows open here",
                12.0 * k,
                Weight::Regular,
                hint,
                blank,
                Align::Center,
                one,
            );
        }
        // The strip at the scale that makes a card as tall as the row, or
        // smaller where the strip is too long for the panel.
        let start = row.columns.first().map_or(0.0, |c| c.span.x);
        let end = row.columns.last().map_or(0.0, |c| c.span.x + c.span.width);
        let scale = (inner.height / area.height).min(inner.width / (end - start).max(1.0));
        let cards_h = area.height * scale;
        let top = inner.y + (inner.height - cards_h) / 2.0;
        let gap = 3.0 * k;
        for column in &row.columns {
            let x = inner.x + (column.span.x - start) * scale;
            let w = (column.span.width * scale).max(4.0);
            let on_screen = current
                && column.span.x < row.view.x + row.view.width
                && column.span.x + column.span.width > row.view.x;
            let count = f64::from(u32::try_from(column.windows.len().max(1)).unwrap_or(1));
            let each = (cards_h - gap * (count - 1.0)) / count;
            for (i, window) in (0u32..).zip(&column.windows) {
                let rect = Rect::new(x, top + f64::from(i) * (each + gap), w, each);
                let mut card = tile(window, on_screen, rect, k);
                if !current {
                    card.look = Look::OffScreen;
                }
                if card.title_rect.is_some() {
                    card.title = title_of(window.id)
                        .map(|t| tidy_title(&t, &label(&window.app_name)))
                        .unwrap_or_default();
                }
                card.paint(&mut scene, under, k);
            }
        }
        y += h + row_gap;
    }
    scene
}

#[cfg(test)]
mod tests {
    use spool_core::{OverviewColumn, OverviewWindow, Span, WorkspaceRow};

    use super::*;
    use crate::scene::Item;

    fn window(id: u64, name: &str, focused: bool) -> OverviewWindow {
        OverviewWindow {
            id: WindowId(id),
            app_id: format!("app.{name}"),
            app_name: name.to_owned(),
            focused,
        }
    }

    fn row(windows: Vec<OverviewWindow>) -> WorkspaceRow {
        let columns = (0u32..)
            .zip(windows)
            .map(|(i, w)| OverviewColumn {
                span: Span {
                    x: f64::from(i) * 700.0,
                    width: 690.0,
                },
                windows: vec![w],
            })
            .collect();
        WorkspaceRow {
            columns,
            view: Span {
                x: 0.0,
                width: 1440.0,
            },
        }
    }

    fn all() -> Workspaces {
        Workspaces {
            area: Rect::new(0.0, 0.0, 1440.0, 900.0),
            current: 1,
            rows: vec![
                row(vec![window(1, "Slack", false)]),
                row(vec![
                    window(2, "Terminal", true),
                    window(3, "Safari", false),
                ]),
                row(Vec::new()),
            ],
        }
    }

    #[test]
    fn every_workspace_is_a_row_and_the_current_one_is_biggest() {
        let scene = scene(&all(), |_| None, 1.0);
        let height_of = |id: u64| {
            scene
                .targets
                .iter()
                .find(|(_, w)| *w == WindowId(id))
                .map(|(r, _)| r.height)
        };
        let (slack, terminal) = (height_of(1), height_of(2));
        assert!(terminal > slack, "{terminal:?} vs {slack:?}");
        let words: Vec<&str> = scene
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Text(t) => Some(t.text.as_str()),
                _ => None,
            })
            .collect();
        for word in ["1", "2", "3", "Slack", "Terminal", "Safari"] {
            assert!(words.contains(&word), "{word} missing");
        }
        assert!(words.iter().any(|w| w.starts_with("Empty")));
        let f = scene.frame;
        assert!(f.y >= 0.0 && f.max_y() <= 900.0 && f.x >= 0.0 && f.max_x() <= 1440.0);
    }

    #[test]
    fn clicking_a_card_on_another_workspace_picks_its_window() {
        let scene = scene(&all(), |_| None, 1.0);
        let slack = scene
            .targets
            .iter()
            .find(|(_, w)| *w == WindowId(1))
            .map(|(r, _)| r.center());
        assert_eq!(slack.and_then(|at| scene.hit(at)), Some(WindowId(1)));
    }
}
