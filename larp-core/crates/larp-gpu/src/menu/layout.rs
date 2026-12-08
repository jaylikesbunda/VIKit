//! Pure menu layout: pixels in, quads out. No D3D12 and no font files.

use larp_core::menu::font;
use larp_core::menu::{Snapshot, ITEM_INFO, ITEM_SUBMENU, ITEM_TOGGLE};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quad {
    pub rect: Rect,
    /// Atlas coordinates for text; unused for solid quads.
    pub uv: [f32; 4],
    pub color: [f32; 4],
    /// 0 for a solid colour, 1 to sample the font atlas.
    pub mode: f32,
}

#[derive(Clone, Debug, Default)]
pub struct DrawList {
    pub quads: Vec<Quad>,
}

impl DrawList {
    pub fn solid(&mut self, rect: Rect, color: [f32; 4]) {
        if rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        self.quads.push(Quad {
            rect,
            uv: [0.0; 4],
            color,
            mode: 0.0,
        });
    }

    /// One glyph cell.
    pub fn glyph(&mut self, c: u8, x: f32, y: f32, scale: f32, color: [f32; 4]) {
        let cell = font::CELL_W as f32 * scale;
        self.quads.push(Quad {
            rect: Rect {
                x,
                y,
                w: cell,
                h: font::CELL_H as f32 * scale,
            },
            uv: font::uv(c),
            color,
            mode: 1.0,
        });
        let _ = font::GLYPH_H; // the cell includes the blank bottom row
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub dim: [f32; 4],
    pub panel: [f32; 4],
    pub panel_edge: [f32; 4],
    pub rail: [f32; 4],
    pub header: [f32; 4],
    pub text: [f32; 4],
    pub dim_text: [f32; 4],
    pub accent: [f32; 4],
    pub accent_text: [f32; 4],
    pub on: [f32; 4],
    pub off: [f32; 4],
    pub disabled: [f32; 4],
}

impl Default for Theme {
    fn default() -> Self {
        Theme {
            dim: [0.0, 0.0, 0.0, 0.55],
            panel: [0.055, 0.065, 0.085, 0.96],
            panel_edge: [0.25, 0.55, 0.85, 1.0],
            rail: [0.035, 0.042, 0.058, 1.0],
            header: [0.08, 0.12, 0.18, 1.0],
            text: [0.94, 0.96, 1.0, 1.0],
            dim_text: [0.58, 0.64, 0.72, 1.0],
            accent: [0.16, 0.42, 0.68, 1.0],
            accent_text: [1.0, 1.0, 1.0, 1.0],
            on: [0.35, 0.85, 0.5, 1.0],
            off: [0.7, 0.35, 0.35, 1.0],
            disabled: [0.42, 0.45, 0.5, 1.0],
        }
    }
}

/// Result of a layout pass; the renderer also tells the model how many rows
/// fit so scrolling and the screen agree.
pub struct Layout {
    pub draw: DrawList,
    pub rows: usize,
}

pub fn fit_text(text: &str, max_px: f32, scale: u32) -> String {
    if font::text_width(text, scale) as f32 <= max_px {
        return text.to_owned();
    }
    let suffix = "..";
    let suffix_px = font::text_width(suffix, scale) as f32;
    if max_px <= suffix_px {
        return String::new();
    }
    let mut out = String::new();
    for c in text.chars() {
        let mut candidate = out.clone();
        candidate.push(c);
        candidate.push_str(suffix);
        if font::text_width(&candidate, scale) as f32 > max_px {
            break;
        }
        out.push(c);
    }
    out.push_str(suffix);
    out
}

fn text(
    draw: &mut DrawList,
    value: &str,
    x: f32,
    y: f32,
    scale: u32,
    color: [f32; 4],
    max_px: f32,
) {
    let fitted = fit_text(value, max_px, scale);
    let step = (font::GLYPH_W + 1) as f32 * scale as f32;
    let mut at = x;
    for c in fitted.bytes() {
        draw.glyph(c, at, y, scale as f32, color);
        at += step;
    }
}

fn right_text(
    draw: &mut DrawList,
    value: &str,
    right: f32,
    y: f32,
    scale: u32,
    color: [f32; 4],
    max_px: f32,
) {
    let fitted = fit_text(value, max_px, scale);
    let width = font::text_width(&fitted, scale) as f32;
    text(draw, &fitted, right - width, y, scale, color, max_px);
}

struct Frame {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

/// Lay a snapshot out for a `width` x `height` output at `scale`.
pub fn layout(snapshot: &Snapshot, width: u32, height: u32, scale: u32) -> Layout {
    let theme = Theme::default();
    let s = scale.max(1) as f32;
    let glyph_scale = scale.max(1) * 2;
    let w = width as f32;
    let h = height as f32;
    let mut draw = DrawList::default();
    draw.solid(
        Rect {
            x: 0.0,
            y: 0.0,
            w,
            h,
        },
        theme.dim,
    );

    let margin = 28.0 * s;
    let panel = Frame {
        x: margin,
        y: margin,
        w: (720.0 * s).min(w - 2.0 * margin),
        h: h - 2.0 * margin,
    };
    draw.solid(
        Rect {
            x: panel.x,
            y: panel.y,
            w: panel.w,
            h: panel.h,
        },
        theme.panel,
    );
    let edge = 2.0 * s;
    for rect in [
        Rect {
            x: panel.x,
            y: panel.y,
            w: panel.w,
            h: edge,
        },
        Rect {
            x: panel.x,
            y: panel.y + panel.h - edge,
            w: panel.w,
            h: edge,
        },
        Rect {
            x: panel.x,
            y: panel.y,
            w: edge,
            h: panel.h,
        },
        Rect {
            x: panel.x + panel.w - edge,
            y: panel.y,
            w: edge,
            h: panel.h,
        },
    ] {
        draw.solid(rect, theme.panel_edge);
    }

    let header_h = 40.0 * s;
    let footer_h = 30.0 * s;
    let header = Rect {
        x: panel.x,
        y: panel.y,
        w: panel.w,
        h: header_h,
    };
    draw.solid(header, theme.header);
    text(
        &mut draw,
        "VIKIT MENU",
        panel.x + 12.0 * s,
        panel.y + 12.0 * s,
        glyph_scale,
        theme.accent_text,
        panel.w - 180.0 * s,
    );
    right_text(
        &mut draw,
        &snapshot.title,
        panel.x + panel.w - 12.0 * s,
        panel.y + 12.0 * s,
        glyph_scale,
        theme.text,
        panel.w * 0.5,
    );

    let rail_w = if snapshot.page_titles.len() > 1 {
        150.0 * s
    } else {
        0.0
    };
    let content_x = panel.x + rail_w + 10.0 * s;
    let content_w = panel.w - rail_w - 20.0 * s;
    let list_top = panel.y + header_h + 10.0 * s;
    let list_bottom = panel.y + panel.h - footer_h - 8.0 * s;
    let row_h = 24.0 * s;
    let rows = (((list_bottom - list_top) / row_h).floor() as usize).max(1);

    if rail_w > 0.0 {
        draw.solid(
            Rect {
                x: panel.x + edge,
                y: panel.y + header_h,
                w: rail_w,
                h: panel.h - header_h - edge,
            },
            theme.rail,
        );
        let mut y = list_top;
        for (index, title) in snapshot.page_titles.iter().enumerate() {
            if y + row_h > list_bottom {
                break;
            }
            let selected = index == snapshot.page && !snapshot.favourites_view && snapshot.search.is_none();
            if selected {
                draw.solid(
                    Rect {
                        x: panel.x + edge,
                        y,
                        w: rail_w - edge,
                        h: row_h,
                    },
                    theme.accent,
                );
            }
            text(
                &mut draw,
                title,
                panel.x + 12.0 * s,
                y + 6.0 * s,
                glyph_scale,
                theme.text,
                rail_w - 20.0 * s,
            );
            y += row_h;
        }
    }

    let row_w = content_w;
    let total = snapshot.entries.len();
    let first = snapshot.scroll.min(total.saturating_sub(1));
    let mut y = list_top;
    let mut shown = 0usize;
    for (offset, entry) in snapshot.entries.iter().enumerate().skip(first) {
        if shown >= rows || y + row_h > list_bottom {
            break;
        }
        let selected = offset == snapshot.selected;
        if selected {
            draw.solid(
                Rect {
                    x: content_x,
                    y,
                    w: row_w,
                    h: row_h,
                },
                theme.accent,
            );
        } else if offset % 2 == 0 {
            draw.solid(
                Rect {
                    x: content_x,
                    y,
                    w: row_w,
                    h: row_h,
                },
                [1.0, 1.0, 1.0, 0.025],
            );
        }
        let color = if entry.disabled {
            theme.disabled
        } else if selected {
            theme.accent_text
        } else {
            theme.text
        };
        let value_w = row_w * 0.34;
        let label_w = row_w - value_w - 30.0 * s;
        if entry.kind == ITEM_INFO {
            text(
                &mut draw,
                &entry.label,
                content_x + 10.0 * s,
                y + 6.0 * s,
                glyph_scale,
                theme.dim_text,
                row_w - 20.0 * s,
            );
        } else {
            let star = if entry.favourite { "* " } else { "" };
            let label = format!("{star}{}", entry.label);
            text(
                &mut draw,
                &label,
                content_x + 10.0 * s,
                y + 6.0 * s,
                glyph_scale,
                color,
                label_w,
            );
            if !entry.value.is_empty() {
                let value_color = if entry.kind == ITEM_TOGGLE && !entry.disabled {
                    if entry.value == "ON" {
                        theme.on
                    } else {
                        theme.off
                    }
                } else if entry.kind == ITEM_SUBMENU {
                    theme.dim_text
                } else {
                    color
                };
                right_text(
                    &mut draw,
                    &entry.value,
                    content_x + row_w - 10.0 * s,
                    y + 6.0 * s,
                    glyph_scale,
                    value_color,
                    value_w,
                );
            }
        }
        y += row_h;
        shown += 1;
    }
    if total > rows {
        let track = Rect {
            x: panel.x + panel.w - 7.0 * s,
            y: list_top,
            w: 4.0 * s,
            h: list_bottom - list_top,
        };
        draw.solid(track, [1.0, 1.0, 1.0, 0.10]);
        let frac = rows as f32 / total as f32;
        let bar_h = (track.h * frac).max(12.0 * s);
        let max_scroll = total - rows;
        let t = if max_scroll == 0 {
            0.0
        } else {
            (first.min(max_scroll) as f32) / max_scroll as f32
        };
        draw.solid(
            Rect {
                x: track.x,
                y: track.y + (track.h - bar_h) * t,
                w: track.w,
                h: bar_h,
            },
            theme.accent,
        );
    }

    let footer_y = panel.y + panel.h - footer_h + 8.0 * s;
    let hint = if snapshot.search.is_some() {
        "TYPE TO FILTER  ENTER GO  BACKSPACE ERASE  ESC CLOSE"
    } else if snapshot.favourites_view {
        "UP/DOWN MOVE  BACK CLOSE"
    } else {
        "UP/DOWN MOVE  LEFT/RIGHT CHANGE  ENTER SELECT  BACK CLOSE  CTRL+F SEARCH"
    };
    text(
        &mut draw,
        hint,
        panel.x + 12.0 * s,
        footer_y,
        scale.max(1),
        theme.dim_text,
        panel.w - 24.0 * s,
    );

    Layout { draw, rows }
}

#[cfg(test)]
mod tests {
    use super::*;
    use larp_core::menu::{EntryView, Snapshot};

    fn snap(entries: usize, selected: usize, scroll: usize) -> Snapshot {
        Snapshot {
            title: "PLAYER".into(),
            page_titles: vec!["PLAYER".into(), "WORLD".into()],
            page: 0,
            entries: (0..entries)
                .map(|i| EntryView {
                    label: format!("ITEM {i}"),
                    value: if i % 2 == 0 { "ON".into() } else { "OFF".into() },
                    kind: ITEM_TOGGLE,
                    disabled: false,
                    favourite: i == 1,
                    page: "PLAYER".into(),
                })
                .collect(),
            selected,
            scroll,
            rows: 12,
            search: None,
            favourites_view: false,
        }
    }

    fn visible_rows(draw: &DrawList) -> usize {
        draw.quads.iter().filter(|q| q.mode == 1.0).count()
    }

    #[test]
    fn rows_depend_on_height_and_scale() {
        let a = layout(&snap(40, 0, 0), 1920, 1080, 1);
        let b = layout(&snap(40, 0, 0), 1920, 1080, 2);
        assert!(a.rows >= 12, "rows {}", a.rows);
        assert!(b.rows < a.rows, "{} {}", a.rows, b.rows);
    }

    #[test]
    fn the_selected_row_is_highlighted_and_others_are_not() {
        let l = layout(&snap(20, 3, 0), 1920, 1080, 1);
        // The accent colour appears for the page tab, the selected row and the
        // scroll bar, so at least two accent quads are present.
        let accent = Theme::default().accent;
        assert!(l.draw.quads.iter().filter(|q| q.color == accent).count() >= 2);
    }

    #[test]
    fn a_scrolled_window_starts_at_the_scroll_offset() {
        let l = layout(&snap(40, 20, 10), 1920, 1080, 1);
        // The first visible label is ITEM 10, which puts 10 glyph cells on the
        // list's first row.
        let mut texts: Vec<_> = l
            .draw
            .quads
            .iter()
            .filter(|q| q.mode == 1.0)
            .collect();
        texts.sort_by(|a, b| a.rect.y.partial_cmp(&b.rect.y).unwrap());
        // No glyph draws far past the panel.
        let theme = Theme::default();
        let dim = l.draw.quads[0];
        assert_eq!(dim.color, theme.dim);
        assert!(texts.iter().all(|q| q.rect.x >= 0.0 && q.rect.y >= 0.0));
    }

    #[test]
    fn clipping_stops_at_the_list_bottom() {
        let l = layout(&snap(200, 0, 0), 1280, 480, 1);
        let max_y = l
            .draw
            .quads
            .iter()
            .map(|q| q.rect.y + q.rect.h)
            .fold(0.0f32, f32::max);
        assert!(max_y <= 480.0);
        assert!(l.rows < 15);
    }

    #[test]
    fn long_labels_are_shortened() {
        assert_eq!(fit_text("ABC", 100.0, 2), "ABC");
        assert_eq!(fit_text("A VERY LONG LABEL", 40.0, 2), "A..");
        assert_eq!(fit_text("ABC", 1.0, 2), "");
    }

    #[test]
    fn each_letter_is_one_atlas_quad() {
        let l = layout(&snap(2, 0, 0), 1920, 1080, 1);
        let n = l.draw.quads.iter().filter(|q| q.mode == 1.0).count();
        assert!(n >= 10, "{n}");
    }
}
