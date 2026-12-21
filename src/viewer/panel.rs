//! The panel listing the keys, over the view: drawn here pixel by pixel, the graphics card only
//! enlarges it.

use super::daylight;

/// What the panel tells about the viewer, besides its keys.
#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub speed: f32,
    pub hour: f32,
    pub time_goes_by: bool,
}

#[derive(Debug, PartialEq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    /// sRGB and opacity.
    pub rgba: Vec<u8>,
}

/// Keys, what they do, and the current value of what they change.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    keys: &'static [&'static str],
    action: &'static str,
    value: String,
}

pub fn lines(status: &Status) -> Vec<Line> {
    let line = |keys, action, value: String| Line { keys, action, value };
    let plain = |keys, action| line(keys, action, String::new());
    vec![
        plain(&["WASD", "ZQSD", "Arrows"], "Move"),
        plain(&["Space", "Shift"], "Up / down"),
        plain(&["Right mouse"], "Hold to look around"),
        plain(&["Ctrl"], "Go faster"),
        line(&["Mouse wheel"], "Speed", format!("{:.0}", status.speed)),
        line(&["Page Up", "Page Down"], "Time", daylight::clock(status.hour)),
        line(&["C"], "Let time go by", if status.time_goes_by { "on" } else { "off" }.to_owned()),
        plain(&["N"], "Noon / midnight"),
        plain(&["F2"], "Screenshot"),
        plain(&["H"], "Hide or show this"),
        plain(&["Esc"], "Quit"),
    ]
}

const BACKGROUND: [u8; 4] = [10, 13, 24, 220];
const KEY: [u8; 4] = [52, 58, 78, 255];
/// Under a key, as if it stood out.
const KEY_EDGE: [u8; 4] = [28, 32, 46, 255];
const KEY_TEXT: [u8; 4] = [255, 255, 255, 255];
const ACTION_TEXT: [u8; 4] = [214, 220, 232, 255];
const VALUE_TEXT: [u8; 4] = [255, 205, 110, 255];

const PADDING: usize = 6;
const LINE_HEIGHT: usize = 15;
const KEY_HEIGHT: usize = 12;
/// On each side of the letters of a key.
const KEY_PADDING: usize = 3;
const GAP: usize = 3;
const COLUMN_GAP: usize = 8;

pub fn draw(lines: &[Line]) -> Picture {
    let keys_width = |line: &Line| {
        line.keys.iter().map(|key| text_width(key) + 2 * KEY_PADDING + GAP).sum::<usize>() - GAP
    };
    let actions_x = PADDING + lines.iter().map(keys_width).max().unwrap_or(0) + COLUMN_GAP;
    // Values stand in a column of their own, wide enough for any: the panel never changes size.
    let values_x = actions_x + lines.iter().map(|line| text_width(line.action)).max().unwrap_or(0) + COLUMN_GAP;
    let width = values_x + text_width("00:00") + PADDING;
    let height = 2 * PADDING + lines.len() * LINE_HEIGHT - (LINE_HEIGHT - KEY_HEIGHT);

    let mut picture = Picture { width, height, rgba: vec![0; width * height * 4] };
    picture.fill_rounded([0, 0], [width, height], BACKGROUND);
    for (index, line) in lines.iter().enumerate() {
        let y = PADDING + index * LINE_HEIGHT;
        let mut x = PADDING;
        for key in line.keys {
            let key_width = text_width(key) + 2 * KEY_PADDING;
            picture.fill_rounded([x, y], [key_width, KEY_HEIGHT], KEY_EDGE);
            picture.fill_rounded([x, y], [key_width, KEY_HEIGHT - 1], KEY);
            picture.write([x + KEY_PADDING, y + 2], key, KEY_TEXT);
            x += key_width + GAP;
        }
        picture.write([actions_x, y + 2], line.action, ACTION_TEXT);
        picture.write([values_x, y + 2], &line.value, VALUE_TEXT);
    }
    picture
}

impl Picture {
    fn set(&mut self, x: usize, y: usize, color: [u8; 4]) {
        let at = (y * self.width + x) * 4;
        self.rgba[at..at + 4].copy_from_slice(&color);
    }

    /// A rectangle without its four corner pixels.
    fn fill_rounded(&mut self, [left, top]: [usize; 2], [width, height]: [usize; 2], color: [u8; 4]) {
        for y in 0..height {
            for x in 0..width {
                let is_corner = (x == 0 || x == width - 1) && (y == 0 || y == height - 1);
                if !is_corner {
                    self.set(left + x, top + y, color);
                }
            }
        }
    }

    fn write(&mut self, [mut x, y]: [usize; 2], text: &str, color: [u8; 4]) {
        for letter in text.chars() {
            for (row, pixels) in letter_rows(letter).into_iter().flatten().enumerate() {
                for (column, _) in pixels.bytes().enumerate().filter(|&(_, pixel)| pixel == b'#') {
                    self.set(x + column, y + row, color);
                }
            }
            x += advance(letter);
        }
    }
}

fn text_width(text: &str) -> usize {
    text.chars().map(advance).sum::<usize>().saturating_sub(1)
}

/// From a letter to the next.
fn advance(letter: char) -> usize {
    let widest = letter_rows(letter).into_iter().flatten().filter_map(|row| row.rfind('#')).max();
    widest.map_or(4, |last| last + 2)
}

/// `None` for spaces, and for letters the font does not have.
fn letter_rows(letter: char) -> Option<[&'static str; 8]> {
    let (index, rows) = FONT.iter().find_map(|(letters, rows)| Some((letters.find(letter)?, rows)))?;
    Some(rows.map(|row| {
        let start = (index * CELL_WIDTH).min(row.len());
        &row[start..(start + CELL_WIDTH).min(row.len())]
    }))
}

const CELL_WIDTH: usize = 6;

/// Letters of 5 × 7 pixels, and one row below for tails.
const FONT: [(&str, [&str; 8]); 6] = [
    (
        "ABCDEFGHIJKLM",
        [
            ".###. ####. .###. ####. ##### ##### .#### #...# ###.. ....# #...# #.... #...#",
            "#...# #...# #...# #...# #.... #.... #.... #...# .#... ....# #..#. #.... ##.##",
            "#...# ####. #.... #...# ###.. ###.. #..## ##### .#... ....# ###.. #.... #.#.#",
            "##### #...# #.... #...# #.... #.... #...# #...# .#... ....# #..#. #.... #...#",
            "#...# #...# #.... #...# #.... #.... #...# #...# .#... ....# #...# #.... #...#",
            "#...# #...# #...# #...# #.... #.... #...# #...# .#... #...# #...# #.... #...#",
            "#...# ####. .###. ####. ##### #.... .###. #...# ###.. .###. #...# ##### #...#",
            "..... ..... ..... ..... ..... ..... ..... ..... ..... ..... ..... ..... .....",
        ],
    ),
    (
        "NOPQRSTUVWXYZ",
        [
            "#...# .###. ####. .###. ####. .#### ##### #...# #...# #...# #...# #...# #####",
            "##..# #...# #...# #...# #...# #.... ..#.. #...# #...# #...# .#.#. .#.#. ....#",
            "#.#.# #...# ####. #...# ####. .###. ..#.. #...# #...# #...# ..#.. ..#.. ...#.",
            "#..## #...# #.... #...# #...# ....# ..#.. #...# #...# #...# .#.#. ..#.. ..#..",
            "#...# #...# #.... #...# #...# ....# ..#.. #...# .#.#. #.#.# #...# ..#.. .#...",
            "#...# #...# #.... #..#. #...# #...# ..#.. #...# .#.#. ##.## #...# ..#.. #....",
            "#...# .###. #.... .##.# #...# .###. ..#.. .###. ..#.. #...# #...# ..#.. #####",
            "..... ..... ..... ..... ..... ..... ..... ..... ..... ..... ..... ..... .....",
        ],
    ),
    (
        "abcdefghijklm",
        [
            "..... #.... ..... ....# ..... .##.. ..... #.... #.... ....# #.... #.... .....",
            "..... #.... ..... ....# ..... #.... ..... #.... ..... ..... #.... #.... .....",
            ".###. #.##. .###. .##.# .###. ###.. .#### #.##. #.... ....# #..#. #.... ##.#.",
            "....# ##..# #...# #..## #...# #.... #...# ##..# #.... ....# #.#.. #.... #.#.#",
            ".#### #...# #.... #...# ##### #.... #...# #...# #.... ....# ##... #.... #.#.#",
            "#...# #...# #...# #...# #.... #.... .#### #...# #.... #...# #.#.. #.... #...#",
            ".#### ####. .###. .#### .#### #.... ....# #...# #.... #...# #..#. .#... #...#",
            "..... ..... ..... ..... ..... ..... ####. ..... ..... .###. ..... ..... .....",
        ],
    ),
    (
        "nopqrstuvwxyz",
        [
            "..... ..... ..... ..... ..... ..... .#... ..... ..... ..... ..... ..... .....",
            "..... ..... ..... ..... ..... ..... .#... ..... ..... ..... ..... ..... .....",
            "####. .###. #.##. .##.# #.##. .#### ###.. #...# #...# #...# #...# #...# #####",
            "#...# #...# ##..# #..## ##..# #.... .#... #...# #...# #...# .#.#. #...# ...#.",
            "#...# #...# #...# #...# #.... .###. .#... #...# #...# #.#.# ..#.. #...# ..#..",
            "#...# #...# ####. .#### #.... ....# .#... #...# .#.#. #.#.# .#.#. .#### .#...",
            "#...# .###. #.... ....# #.... ####. ..#.. .#### ..#.. .#### #...# ....# #####",
            "..... ..... #.... ....# ..... ..... ..... ..... ..... ..... ..... ####. .....",
        ],
    ),
    (
        "0123456789:/.",
        [
            ".###. .#... .###. .###. ...## ##### ..##. ##### .###. .###. ..... ....# .....",
            "#...# ##... #...# #...# ..#.# #.... .#... #...# #...# #...# #.... ....# .....",
            "#..## .#... ....# ....# .#..# ####. #.... ....# #...# #...# #.... ...#. .....",
            "#.#.# .#... ..##. ..##. #...# ....# ####. ...#. .###. .#### ..... ..#.. .....",
            "##..# .#... .#... ....# ##### ....# #...# ..#.. #...# ....# ..... .#... .....",
            "#...# .#... #...# #...# ....# #...# #...# ..#.. #...# ...#. #.... #.... .....",
            ".###. ###.. ##### .###. ....# .###. .###. ..#.. .###. .##.. #.... #.... #....",
            "..... ..... ..... ..... ..... ..... ..... ..... ..... ..... ..... ..... .....",
        ],
    ),
    (
        "-",
        [
            ".....",
            ".....",
            ".....",
            "#####",
            ".....",
            ".....",
            ".....",
            ".....",
        ],
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: Status = Status { speed: 24.0, hour: 12.0, time_goes_by: false };

    #[test]
    fn the_font_has_every_letter_of_the_panel() {
        for line in lines(&STATUS) {
            let texts = line.keys.iter().copied().chain([line.action, line.value.as_str(), "0123456789:on"]);
            for letter in texts.flat_map(str::chars).filter(|letter| *letter != ' ') {
                assert!(letter_rows(letter).is_some(), "{letter}");
            }
        }
    }

    #[test]
    fn letters_take_the_room_they_need() {
        assert_eq!(text_width("i"), 1);
        assert_eq!(text_width("Hi"), 5 + 1 + 1);
        assert_eq!(letter_rows('T').unwrap()[0], "##### ");
    }

    #[test]
    fn the_panel_keeps_its_size_when_values_change() {
        let fast = Status { speed: 2000.0, hour: 23.9, time_goes_by: true };
        let (before, after) = (draw(&lines(&STATUS)), draw(&lines(&fast)));
        assert_eq!((before.width, before.height), (after.width, after.height));
        assert_ne!(before.rgba, after.rgba);
    }
}
