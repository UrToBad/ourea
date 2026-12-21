//! The text of signs, written with the game's own font on the board's texture.

use std::collections::HashMap;

use crate::json::{self, Value};
use crate::nbt::Tag;
use crate::textures::{Image, Maker, Quad, TILE};

/// Text colours of the dyes, which are not those of wool.
const TEXT_COLORS: [(&str, u32); 16] = [
    ("white", 0xFFFFFF),
    ("orange", 0xFF681F),
    ("magenta", 0xFF00FF),
    ("light_blue", 0x9AC0CD),
    ("yellow", 0xFFFF00),
    ("lime", 0xBFFF00),
    ("pink", 0xFF69B4),
    ("gray", 0x808080),
    ("light_gray", 0xD3D3D3),
    ("cyan", 0x00FFFF),
    ("purple", 0xA020F0),
    ("blue", 0x0000FF),
    ("brown", 0x8B4513),
    ("green", 0x00FF00),
    ("red", 0xFF0000),
    ("black", 0x000000),
];

/// One side of a sign.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Writing {
    lines: Vec<String>,
    color: [u8; 3],
}

/// How the letters are laid on a kind of sign.
#[derive(Debug, Clone, Copy)]
pub struct Lettering {
    /// Size of a pixel of the font, in blocks.
    pub pixel: f32,
    /// Pixels of the font from a line to the next.
    pub line_height: f32,
    /// Texels of the board across a pixel of the font, more when they do not line up.
    pub texels: f32,
}

impl Writing {
    /// The front and back of a sign's block entity, `None` where nothing is written.
    pub fn of_sign(entity: &Tag) -> [Option<Writing>; 2] {
        if entity.get("front_text").is_some() || entity.get("back_text").is_some() {
            return ["front_text", "back_text"].map(|side| {
                let side = entity.get(side)?;
                let lines = side.get("messages")?.as_list()?.iter().map(plain_text).collect();
                Writing::new(lines, side.get("color"), side.get("has_glowing_text"))
            });
        }
        // Before 1.20, signs had one side.
        let lines = ["Text1", "Text2", "Text3", "Text4"].map(|key| entity.get(key).map(plain_text).unwrap_or_default());
        [Writing::new(lines.to_vec(), entity.get("Color"), entity.get("GlowingText")), None]
    }

    fn new(lines: Vec<String>, color: Option<&Tag>, glowing: Option<&Tag>) -> Option<Writing> {
        if lines.iter().all(|line| line.trim().is_empty()) {
            return None;
        }
        let name = color.and_then(Tag::as_str).unwrap_or("black");
        let color = TEXT_COLORS.iter().find(|(dye, _)| *dye == name).map_or(0, |(_, color)| *color);
        let glowing = glowing.and_then(Tag::as_i64).unwrap_or(0) != 0;
        let color = match (glowing, color) {
            (true, 0) => 0xF0EBCC,
            (_, color) => color,
        };
        let rgb = [(color >> 16) as u8, (color >> 8) as u8, color as u8];
        Some(Writing { lines, color: if glowing { rgb } else { rgb.map(|c| (c as f32 * 0.4) as u8) } })
    }
}

/// The letters of a text component, without its styles.
fn plain_text(tag: &Tag) -> String {
    match tag {
        // Before 1.21.5, components were JSON inside a string.
        Tag::String(text) => match json::parse(text) {
            Ok(value @ (Value::String(_) | Value::Object(_) | Value::Array(_))) => plain_json(&value),
            _ => text.clone(),
        },
        Tag::List(parts) => parts.iter().map(component_text).collect(),
        _ => component_text(tag),
    }
}

fn component_text(tag: &Tag) -> String {
    match tag {
        Tag::String(text) => text.clone(),
        Tag::List(parts) => parts.iter().map(component_text).collect(),
        _ => {
            let own = tag.get("text").or_else(|| tag.get("")).and_then(Tag::as_str).unwrap_or("");
            own.to_owned() + &tag.get("extra").map(component_text).unwrap_or_default()
        }
    }
}

fn plain_json(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().map(plain_json).collect(),
        _ => {
            let own = value.get("text").and_then(Value::as_str).unwrap_or("");
            own.to_owned() + &value.get("extra").map(plain_json).unwrap_or_default()
        }
    }
}

/// A letter, in pixels of the font.
struct Glyph {
    /// Rows from the top of the line to the letter's first row.
    top: f32,
    width: usize,
    height: usize,
    /// Pixels of its image for a pixel of the font.
    scale: f32,
    advance: f32,
    ink: Vec<bool>,
}

pub struct Font {
    glyphs: HashMap<char, Glyph>,
}

impl Font {
    fn load(maker: &mut Maker) -> Font {
        let mut font = Font { glyphs: HashMap::new() };
        font.read_definition(maker, "default", 0);
        if font.glyphs.is_empty() {
            // Before 1.13, a single image in the order of ASCII.
            let rows: Vec<String> =
                (0..8u8).map(|row| (0..16).map(|column| if row < 2 { '\0' } else { (row * 16 + column) as char }).collect()).collect();
            font.read_bitmap(maker, "font/ascii", &rows, 16, 7.0, 8.0);
        }
        font
    }

    fn read_definition(&mut self, maker: &mut Maker, name: &str, depth: usize) {
        let Some(data) = maker.file(&format!("assets/minecraft/font/{name}.json")) else { return };
        let Ok(definition) = json::parse(&String::from_utf8_lossy(&data)) else { return };
        for provider in definition.get("providers").and_then(Value::as_array).unwrap_or_default() {
            let text = |key: &str| provider.get(key).and_then(Value::as_str).map(|text| text.trim_start_matches("minecraft:"));
            let number = |key: &str| provider.get(key).and_then(Value::as_f64).map(|n| n as f32);
            match text("type") {
                Some("reference") if depth < 4 => {
                    if let Some(id) = text("id") {
                        self.read_definition(maker, id, depth + 1);
                    }
                }
                Some("space") => {
                    for (letter, advance) in provider.get("advances").and_then(Value::as_object).unwrap_or_default() {
                        if let (Some(letter), Some(advance)) = (letter.chars().next(), advance.as_f64()) {
                            self.glyphs.entry(letter).or_insert(Glyph::blank(advance as f32));
                        }
                    }
                }
                Some("bitmap") => {
                    let rows: Vec<String> = provider
                        .get("chars")
                        .and_then(Value::as_array)
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|row| row.as_str().map(str::to_owned))
                        .collect();
                    if let Some(file) = text("file") {
                        let (ascent, height) = (number("ascent").unwrap_or(7.0), number("height").unwrap_or(8.0));
                        self.read_bitmap(maker, file.trim_end_matches(".png"), &rows, rows.len(), ascent, height);
                    }
                }
                _ => {}
            }
        }
    }

    /// `row_count` is that of the image, which may hold more than `rows`.
    fn read_bitmap(&mut self, maker: &mut Maker, path: &str, rows: &[String], row_count: usize, ascent: f32, height: f32) {
        let Some(image) = maker.image(path) else { return };
        let columns = rows.iter().map(|row| row.chars().count()).max().unwrap_or(0);
        if columns == 0 || row_count == 0 {
            return;
        }
        let (cell_width, cell_height) = (image.width / columns, image.height / row_count);
        let scale = cell_height as f32 / height;
        for (row, letters) in rows.iter().enumerate() {
            for (column, letter) in letters.chars().enumerate() {
                if letter == '\0' || self.glyphs.contains_key(&letter) {
                    continue;
                }
                let inked = |x: usize, y: usize| image.pixel(column * cell_width + x, row * cell_height + y)[3] >= 128;
                let width = (0..cell_width).rev().find(|&x| (0..cell_height).any(|y| inked(x, y))).map_or(0, |x| x + 1);
                let glyph = if width == 0 {
                    Glyph::blank(4.0)
                } else {
                    Glyph {
                        top: 7.0 - ascent,
                        width,
                        height: cell_height,
                        scale,
                        advance: (width as f32 / scale + 0.5).floor() + 1.0,
                        ink: (0..cell_height).flat_map(|y| (0..width).map(move |x| (x, y))).map(|(x, y)| inked(x, y)).collect(),
                    }
                };
                self.glyphs.insert(letter, glyph);
            }
        }
    }

    fn glyph(&self, letter: char) -> Option<&Glyph> {
        self.glyphs.get(&letter).or_else(|| self.glyphs.get(&'?'))
    }

    fn width(&self, line: &str) -> f32 {
        line.chars().filter_map(|letter| self.glyph(letter)).map(|glyph| glyph.advance).sum()
    }

    /// Whether `line` has ink at `(x, y)`, in pixels of the font from its top left corner.
    fn inked(&self, line: &str, x: f32, y: f32) -> bool {
        let mut start = 0.0;
        for glyph in line.chars().filter_map(|letter| self.glyph(letter)) {
            if x < start {
                return false;
            }
            if x < start + glyph.advance {
                let (column, row) = ((x - start) * glyph.scale, (y - glyph.top) * glyph.scale);
                return row >= 0.0
                    && (column as usize) < glyph.width
                    && (row as usize) < glyph.height
                    && glyph.ink[row as usize * glyph.width + column as usize];
            }
            start += glyph.advance;
        }
        false
    }
}

impl Glyph {
    fn blank(advance: f32) -> Glyph {
        Glyph { top: 0.0, width: 0, height: 0, scale: 1.0, advance, ink: Vec::new() }
    }
}

/// `board`, a face showing pixels `[x0, y0, x1, y1]` of `image`, with `writing` at its centre:
/// cut into as many tiles as it takes for the letters to be sharp.
pub fn write_on(
    maker: &mut Maker,
    board: &Quad,
    image: &Image,
    [x0, y0, x1, y1]: [f32; 4],
    writing: &Writing,
    lettering: Lettering,
) -> Vec<Quad> {
    let font = maker.kept("font", Font::load);
    let board = upright(*board);
    let length = |v: [f32; 3]| v.iter().map(|c| c * c).sum::<f32>().sqrt();
    let (width, height) = (length(board.u), length(board.v));
    let tiles = |side: f32| ((side * lettering.texels / lettering.pixel / TILE as f32 - 1e-3).ceil() as usize).max(1);
    let (columns, rows) = (tiles(width), tiles(height));
    let text_height = writing.lines.len() as f32 * lettering.line_height;
    let widths: Vec<f32> = writing.lines.iter().map(|line| font.width(line)).collect();

    let mut quads = Vec::with_capacity(columns * rows);
    for row in 0..rows {
        for column in 0..columns {
            let mut rgba = Vec::with_capacity(TILE * TILE * 4);
            for j in 0..TILE {
                for i in 0..TILE {
                    // From the left and the top of the board, from 0 to 1.
                    let a = (column as f32 + (i as f32 + 0.5) / TILE as f32) / columns as f32;
                    let b = (row as f32 + (j as f32 + 0.5) / TILE as f32) / rows as f32;
                    let mut texel = image.pixel((x0 + (x1 - x0) * a) as usize, (y0 + (y1 - y0) * b) as usize);
                    let x = (a - 0.5) * width / lettering.pixel;
                    let y = (b - 0.5) * height / lettering.pixel + text_height / 2.0;
                    let line = (y / lettering.line_height).floor();
                    if line >= 0.0 && (line as usize) < writing.lines.len() {
                        let line = line as usize;
                        if font.inked(&writing.lines[line], x + widths[line] / 2.0, y - line as f32 * lettering.line_height) {
                            texel = [writing.color[0], writing.color[1], writing.color[2], 255];
                        }
                    }
                    rgba.extend_from_slice(&texel);
                }
            }
            let (left, bottom) = (column as f32 / columns as f32, (rows - 1 - row) as f32 / rows as f32);
            quads.push(Quad {
                corner: std::array::from_fn(|k| board.corner[k] + board.u[k] * left + board.v[k] * bottom),
                u: board.u.map(|c| c / columns as f32),
                v: board.v.map(|c| c / rows as f32),
                uv: [0.0, 1.0],
                du: [1.0, 0.0],
                dv: [0.0, -1.0],
                texture: maker.texture(rgba),
                cullface: None,
                ..board
            });
        }
    }
    quads
}

/// The same face, with its `v` going up.
pub fn upright(mut quad: Quad) -> Quad {
    if quad.v[1] < 0.0 {
        quad.corner = std::array::from_fn(|k| quad.corner[k] + quad.v[k]);
        quad.uv = std::array::from_fn(|k| quad.uv[k] + quad.dv[k]);
        quad.v = quad.v.map(|c| -c);
        quad.dv = quad.dv.map(|c| -c);
    }
    quad
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_components_of_every_age_are_read() {
        let string = |text: &str| Tag::String(text.to_owned());
        assert_eq!(plain_text(&string("\"Port\"")), "Port");
        assert_eq!(plain_text(&string(r#"{"extra":[{"text":"de "},"Brest"],"text":"Port "}"#)), "Port de Brest");
        assert_eq!(plain_text(&string("Port")), "Port");
        assert_eq!(plain_text(&string("12")), "12");
        let part = Tag::Compound(HashMap::from([("text".to_owned(), string("Brest"))]));
        assert_eq!(plain_text(&Tag::List(vec![string("Port "), part])), "Port Brest");
    }

    #[test]
    fn empty_signs_have_no_writing() {
        let line = |text: &str| Tag::String(text.to_owned());
        let sign = |text: &str| Tag::Compound(HashMap::from([("Text1".to_owned(), line(text))]));
        assert_eq!(Writing::of_sign(&sign("\"\"")), [None, None]);
        assert!(matches!(Writing::of_sign(&sign("\"Port\"")), [Some(_), None]));
    }
}
