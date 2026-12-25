//! 關聯圖的共用畫法：表格卡片、連線、依參照方向分層排列
//! 顏色寫成 var(--名稱)，畫面跟著主題變；匯出時換成固定的淺色

use std::{cmp::Ordering, collections::HashMap};

const WIDTH: f64 = 330.0;
const HEAD: f64 = 40.0;
const ROW: f64 = 28.0;
const GAP_X: f64 = 110.0;
const GAP_Y: f64 = 36.0;
const MARGIN: f64 = 24.0;

/// 匯出用的淺色，名稱與 style.css 一致
const LIGHT: &[(&str, &str)] = &[
    ("--bg", "#f6f5fa"),
    ("--surface", "#ffffff"),
    ("--surface-2", "#ebe8f4"),
    ("--line-strong", "#8f89a8"),
    ("--text", "#1d1a2e"),
    ("--muted", "#5f5a75"),
    ("--accent", "#6550c8"),
    ("--danger", "#b42318"),
    ("--warn", "#8a5a00"),
    ("--data", "#0b7fa3"),
    ("--program", "#946200"),
];

pub type Point = (f64, f64);

pub fn esc(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// 估計文字寬度：等寬字約 0.6 倍字級，中日韓字與字級同寬
fn text_width(text: &str) -> f64 {
    text.chars().map(|c| if c.is_ascii() { 9.7 } else { 16.0 }).sum()
}

/// 放不下就截斷並加省略號
fn fit(text: &str, room: f64) -> String {
    if text_width(text) <= room {
        return text.to_owned();
    }
    let (mut out, mut used) = (String::new(), 12.0);
    for c in text.chars() {
        used += if c.is_ascii() { 9.7 } else { 16.0 };
        if used > room {
            break;
        }
        out.push(c);
    }
    out + "…"
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mark {
    Key,
    Link,
    None,
}

pub struct Line<'a> {
    pub mark: Mark,
    pub name: &'a str,
    pub type_name: &'a str,
    pub color: &'static str,
}

pub struct Card<'a> {
    /// 拖曳時用來找回是哪一張表
    pub id: String,
    pub title: String,
    pub color: &'static str,
    pub stroke_width: u8,
    pub dashed: bool,
    pub lines: Vec<Line<'a>>,
}

pub fn height(lines: usize) -> f64 {
    HEAD + ROW * lines.max(1) as f64 + 8.0
}

pub fn card(card: &Card, (x, y): Point) -> String {
    let tall = height(card.lines.len());
    let dash = if card.dashed { r#" stroke-dasharray="6 4""# } else { "" };
    let mut out = format!(
        r##"<g data-card="{}"><title>{}</title><rect x="{x:.0}" y="{y:.0}" width="{WIDTH}" height="{tall:.0}" rx="10" fill="var(--surface)" stroke="{}" stroke-width="{}"{dash}/><path d="M{:.1},{:.1} h{:.1}" stroke="var(--line-strong)" stroke-width="1" opacity="0.5"/><text fill="var(--text)" font-family="ui-monospace, Menlo, monospace" font-size="16" font-weight="700" x="{:.0}" y="{:.0}">{}</text>"##,
        esc(&card.id),
        esc(&card.title),
        card.color,
        card.stroke_width,
        x + 1.0,
        y + HEAD,
        WIDTH - 2.0,
        x + 14.0,
        y + 26.0,
        esc(&fit(&card.title, WIDTH - 28.0))
    );
    for (index, line) in card.lines.iter().enumerate() {
        let base = y + HEAD + ROW * (index as f64 + 1.0) - 5.0;
        let icon = match line.mark {
            Mark::Key => Some(("var(--program)", crate::icons::glyph("key").path())),
            Mark::Link => Some(("var(--data)", crate::icons::glyph("link").path())),
            Mark::None => None,
        };
        if let Some((color, path)) = icon {
            out.push_str(&format!(
                r##"<path transform="translate({:.0} {:.0})" d="{path}" fill="none" stroke="{color}" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"##,
                x + 11.0,
                base - 13.0
            ));
        }
        // 名稱優先，型別用剩下的寬度
        let room = WIDTH - 32.0 - 14.0;
        let name = fit(line.name, room - 60.0);
        let type_text = fit(line.type_name, room - text_width(&name) - 14.0);
        out.push_str(&format!(
            r##"<g><title>{} {}</title><text fill="{}" font-family="ui-monospace, Menlo, monospace" font-size="16" x="{:.0}" y="{base:.0}">{}</text><text fill="var(--muted)" font-family="ui-monospace, Menlo, monospace" font-size="16" x="{:.0}" y="{base:.0}" text-anchor="end">{}</text></g>"##,
            esc(line.name),
            esc(line.type_name),
            line.color,
            x + 34.0,
            esc(&name),
            x + WIDTH - 14.0,
            esc(&type_text)
        ));
    }
    out + "</g>"
}

/// 外鍵連線：從參照端的欄位連到被參照端的欄位，箭頭指向被參照端
pub fn link(name: &str, color: &str, from: Point, from_line: usize, to: Point, to_line: usize) -> String {
    let line_y = |y: f64, line: usize| y + HEAD + ROW * (line as f64 + 0.5) + 2.0;
    let (fy, ty) = (line_y(from.1, from_line), line_y(to.1, to_line));
    // 兩張卡片左右錯開時接相鄰的邊，上下疊著時都從右邊繞
    let (x1, x2, way) = if from.0 >= to.0 + WIDTH {
        (from.0, to.0 + WIDTH, 1.0)
    } else if to.0 >= from.0 + WIDTH {
        (from.0 + WIDTH, to.0, -1.0)
    } else {
        (from.0 + WIDTH, to.0 + WIDTH, 1.0)
    };
    let pull = ((x1 - x2).abs() / 2.0).max(50.0);
    let out_x = if x1 == from.0 { x1 - pull } else { x1 + pull };
    let in_x = x2 + way * pull;
    let tip = x2 + way * 9.0;
    format!(
        r##"<g stroke="{color}" fill="none" stroke-width="1.8"><title>{}</title><path d="M{x1:.0},{fy:.0} C{out_x:.0},{fy:.0} {in_x:.0},{ty:.0} {x2:.0},{ty:.0}"/><path d="M{tip:.0},{:.0} L{x2:.0},{ty:.0} L{tip:.0},{:.0}"/></g>"##,
        esc(name),
        ty - 5.0,
        ty + 5.0
    )
}

/// 依參照方向分層：被參照的在左、參照它的在右；沒有關聯的排在下方
/// - sizes 是每張表的欄位數，edges 是（參照端, 被參照端）
pub fn layout(sizes: &[usize], edges: &[(usize, usize)]) -> Vec<Point> {
    let count = sizes.len();
    let mut level = vec![0_usize; count];
    // 逐輪往右推；遇到循環時最多推到表的數量為止
    for _ in 0..count.min(32) {
        let mut moved = false;
        for &(from, to) in edges {
            if from != to && level[from] <= level[to] && level[to] + 1 < count.min(12) {
                level[from] = level[to] + 1;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    let linked = |index: usize| edges.iter().any(|(from, to)| from != to && (*from == index || *to == index));
    let mut points = vec![(MARGIN, MARGIN); count];
    let mut bottom = 0.0_f64;
    let mut rank = HashMap::<usize, f64>::new();
    for step in 0..=level.iter().copied().max().unwrap_or(0) {
        let mut column = (0..count).filter(|i| level[*i] == step && linked(*i)).collect::<Vec<_>>();
        // 依左邊已排好的對象的平均高度排序，減少線交叉
        let weight = |index: usize| {
            let heights = edges.iter().filter(|(from, _)| *from == index).filter_map(|(_, to)| rank.get(to)).collect::<Vec<_>>();
            if heights.is_empty() { f64::MAX } else { heights.iter().copied().sum::<f64>() / heights.len() as f64 }
        };
        column.sort_by(|a, b| weight(*a).partial_cmp(&weight(*b)).unwrap_or(Ordering::Equal));
        let mut y = MARGIN;
        for index in column {
            points[index] = (MARGIN + step as f64 * (WIDTH + GAP_X), y);
            rank.insert(index, y);
            y += height(sizes[index]) + GAP_Y;
        }
        bottom = bottom.max(y);
    }
    let alone = (0..count).filter(|i| !linked(*i)).collect::<Vec<_>>();
    let across = (level.iter().max().unwrap_or(&0) + 1).max(3);
    let mut y = bottom.max(MARGIN);
    for row in alone.chunks(across) {
        for (column, index) in row.iter().enumerate() {
            points[*index] = (MARGIN + column as f64 * (WIDTH + GAP_X), y);
        }
        y += row.iter().map(|i| height(sizes[*i])).fold(0.0, f64::max) + GAP_Y;
    }
    points
}

/// 圖的大小：包住每張卡片
pub fn extent(cards: impl Iterator<Item = (Point, usize)>) -> (f64, f64) {
    cards.fold((400.0, 160.0), |(w, h): (f64, f64), ((x, y), lines)| {
        (w.max(x + WIDTH + MARGIN), h.max(y + height(lines) + MARGIN))
    })
}

pub fn svg((w, h): (f64, f64), zoom: f64, body: &str) -> String {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{:.0}" height="{:.0}" viewBox="0 0 {w:.0} {h:.0}">{body}</svg>"##,
        w * zoom,
        h * zoom
    )
}

/// 匯出用：補上底色並把主題顏色換成固定色，離開 pgMote 也看得到
pub fn standalone(svg: &str) -> String {
    let start = svg.find('>').map_or(0, |i| i + 1);
    let mut out = format!(r#"{}<rect width="100%" height="100%" fill="var(--bg)"/>{}"#, &svg[..start], &svg[start..]);
    for (name, value) in LIGHT {
        out = out.replace(&format!("var({name})"), value);
    }
    out
}
