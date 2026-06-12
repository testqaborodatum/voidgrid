//! Phase 2 — ANSI/VT интерпретатор.
//!
//! Поток байт от PowerShell прогоняется через `vte::Parser`; коллбэки трейта
//! `Perform` транслируются в операции над сеткой движка (печать символа,
//! движение курсора, очистка, скролл). Вся терминальная семантика живёт здесь,
//! в крейте voidgrid-term, и не затрагивает ядро движка.

use raylib::prelude::Color;
use vte::{Params, Parser, Perform};

use voidgrid::grids::Grids;
use voidgrid::types::{BufferKey, Character};

/// Терминал: парсер + состояние экрана (курсор, цвета, размеры).
pub struct Term {
    parser: Parser,
    state: TermState,
}

struct TermState {
    buf: BufferKey,
    cols: u32,
    rows: u32,
    cx: u32,
    cy: u32,
    fg: Color,
    bg: Color,
    default_fg: Color,
    default_bg: Color,
    saved: Option<(u32, u32)>,
}

impl Term {
    pub fn new(buf: BufferKey, cols: u32, rows: u32, default_fg: Color, default_bg: Color) -> Self {
        Self {
            parser: Parser::new(),
            state: TermState {
                buf,
                cols,
                rows,
                cx: 0,
                cy: 0,
                fg: default_fg,
                bg: default_bg,
                default_fg,
                default_bg,
                saved: None,
            },
        }
    }

    /// Обновить размеры сетки (после ресайза окна). Курсор поджимается в границы.
    #[allow(dead_code)]
    pub fn resize(&mut self, cols: u32, rows: u32) {
        self.state.cols = cols.max(1);
        self.state.rows = rows.max(1);
        self.state.cx = self.state.cx.min(self.state.cols - 1);
        self.state.cy = self.state.cy.min(self.state.rows - 1);
    }

    /// Переключить «фосфорный» цвет терминала на лету.
    ///
    /// Меняет default_fg и перекрашивает уже выведенные ячейки, которые
    /// печатались текущим default-цветом. Ячейки с явно заданным ANSI-цветом
    /// (через SGR) не трогаем — так раскрашенный вывод не уплощается.
    pub fn set_phosphor(&mut self, grids: &mut Grids, fg: Color) {
        let old = self.state.default_fg;
        if color_eq(self.state.fg, old) {
            // текущий SGR-атрибут шёл по умолчанию — пусть следует за новым
            self.state.fg = fg;
        }
        self.state.default_fg = fg;

        let (w, h, buf) = (self.state.cols, self.state.rows, self.state.buf);
        for y in 0..h {
            for x in 0..w {
                if let Some(mut c) = grids.get(buf).and_then(|b| b.get(x, y)) {
                    if color_eq(c.fcolor, old) {
                        c.fcolor = fg;
                        grids.set_char(buf, x, y, c);
                    }
                }
            }
        }
    }

    /// Скормить очередную порцию байт вывода PowerShell.
    pub fn feed(&mut self, grids: &mut Grids, bytes: &[u8]) {
        let mut perf = Performer { s: &mut self.state, g: grids };
        for &b in bytes {
            self.parser.advance(&mut perf, b);
        }
    }
}

/// Транзиентный исполнитель: на время разбора порции байт держит мутабельную
/// ссылку на сетку и состояние терминала.
struct Performer<'a> {
    s: &'a mut TermState,
    g: &'a mut Grids,
}

impl<'a> Performer<'a> {
    #[inline]
    fn blank(&self) -> Character {
        Character::new(32, 0, self.s.default_fg, self.s.default_bg)
    }

    fn put_char(&mut self, ch: char) {
        // Авто-перенос на границе строки.
        if self.s.cx >= self.s.cols {
            self.s.cx = 0;
            self.line_feed();
        }
        let c = Character::new(ch as u32, 0, self.s.fg, self.s.bg);
        self.g.set_char(self.s.buf, self.s.cx, self.s.cy, c);
        self.s.cx += 1;
    }

    fn line_feed(&mut self) {
        if self.s.cy + 1 >= self.s.rows {
            self.scroll_up();
        } else {
            self.s.cy += 1;
        }
    }

    fn carriage_return(&mut self) {
        self.s.cx = 0;
    }

    fn backspace(&mut self) {
        if self.s.cx > 0 {
            self.s.cx -= 1;
        }
    }

    fn tab(&mut self) {
        let step = 8 - (self.s.cx % 8);
        self.s.cx = (self.s.cx + step).min(self.s.cols - 1);
    }

    /// Сдвинуть содержимое на одну строку вверх, нижнюю очистить.
    fn scroll_up(&mut self) {
        let (w, h, buf) = (self.s.cols, self.s.rows, self.s.buf);
        let blank = self.blank();
        for y in 1..h {
            // Считываем строку-источник в буфер, затем пишем — так избегаем
            // одновременного & и &mut заимствования grids.
            let row: Vec<Character> = (0..w)
                .map(|x| self.g.get(buf).and_then(|b| b.get(x, y)).unwrap_or_else(|| blank.clone()))
                .collect();
            for x in 0..w {
                self.g.set_char(buf, x, y - 1, row[x as usize].clone());
            }
        }
        for x in 0..w {
            self.g.set_char(buf, x, h - 1, blank.clone());
        }
    }

    fn clear_cells(&mut self, x0: u32, y0: u32, x1: u32, y1: u32) {
        let blank = self.blank();
        let buf = self.s.buf;
        let mut y = y0;
        while y <= y1 && y < self.s.rows {
            let (sx, ex) = if y == y0 { (x0, if y0 == y1 { x1 } else { self.s.cols - 1 }) }
                           else if y == y1 { (0, x1) }
                           else { (0, self.s.cols - 1) };
            for x in sx..=ex.min(self.s.cols - 1) {
                self.g.set_char(buf, x, y, blank.clone());
            }
            y += 1;
        }
    }

    fn erase_in_display(&mut self, mode: u16) {
        match mode {
            // 0: от курсора до конца экрана
            0 => self.clear_cells(self.s.cx, self.s.cy, self.s.cols - 1, self.s.rows - 1),
            // 1: от начала экрана до курсора
            1 => self.clear_cells(0, 0, self.s.cx, self.s.cy),
            // 2 (и 3): весь экран
            _ => self.clear_cells(0, 0, self.s.cols - 1, self.s.rows - 1),
        }
    }

    fn erase_in_line(&mut self, mode: u16) {
        let y = self.s.cy;
        match mode {
            0 => self.clear_cells(self.s.cx, y, self.s.cols - 1, y),
            1 => self.clear_cells(0, y, self.s.cx, y),
            _ => self.clear_cells(0, y, self.s.cols - 1, y),
        }
    }

    fn sgr(&mut self, v: &[u16]) {
        if v.is_empty() {
            self.s.fg = self.s.default_fg;
            self.s.bg = self.s.default_bg;
            return;
        }
        let mut i = 0;
        while i < v.len() {
            match v[i] {
                0 => {
                    self.s.fg = self.s.default_fg;
                    self.s.bg = self.s.default_bg;
                }
                30..=37 => self.s.fg = ansi16(v[i] - 30, false),
                90..=97 => self.s.fg = ansi16(v[i] - 90, true),
                40..=47 => self.s.bg = ansi16(v[i] - 40, false),
                100..=107 => self.s.bg = ansi16(v[i] - 100, true),
                39 => self.s.fg = self.s.default_fg,
                49 => self.s.bg = self.s.default_bg,
                38 | 48 => {
                    let is_fg = v[i] == 38;
                    if let Some(&kind) = v.get(i + 1) {
                        if kind == 2 && i + 4 < v.len() {
                            let c = Color::new(v[i + 2] as u8, v[i + 3] as u8, v[i + 4] as u8, 255);
                            if is_fg { self.s.fg = c } else { self.s.bg = c }
                            i += 5;
                            continue;
                        } else if kind == 5 && i + 2 < v.len() {
                            let c = color256(v[i + 2]);
                            if is_fg { self.s.fg = c } else { self.s.bg = c }
                            i += 3;
                            continue;
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
}

impl<'a> Perform for Performer<'a> {
    fn print(&mut self, c: char) {
        self.put_char(c);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x0A | 0x0B | 0x0C => self.line_feed(), // LF, VT, FF
            0x0D => self.carriage_return(),         // CR
            0x08 => self.backspace(),               // BS
            0x09 => self.tab(),                     // HT
            _ => {}                                  // BEL и прочее игнорируем
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], _ignore: bool, c: char) {
        // Приватные режимы (?25h/l, ?1049h и т.п.) — пока игнорируем (Phase 3/4).
        if intermediates.first() == Some(&b'?') {
            return;
        }
        let v: Vec<u16> = params.iter().map(|p| p.first().copied().unwrap_or(0)).collect();
        let n = |idx: usize, def: u16| -> u16 {
            match v.get(idx).copied().unwrap_or(0) {
                0 => def,
                x => x,
            }
        };
        match c {
            'A' => self.s.cy = self.s.cy.saturating_sub(n(0, 1) as u32),                         // вверх
            'B' | 'e' => self.s.cy = (self.s.cy + n(0, 1) as u32).min(self.s.rows - 1),          // вниз
            'C' | 'a' => self.s.cx = (self.s.cx + n(0, 1) as u32).min(self.s.cols - 1),          // вправо
            'D' => self.s.cx = self.s.cx.saturating_sub(n(0, 1) as u32),                         // влево
            'G' | '`' => self.s.cx = (n(0, 1) as u32 - 1).min(self.s.cols - 1),                  // абс. колонка
            'd' => self.s.cy = (n(0, 1) as u32 - 1).min(self.s.rows - 1),                        // абс. строка
            'H' | 'f' => {                                                                       // курсор row;col
                self.s.cy = (n(0, 1) as u32 - 1).min(self.s.rows - 1);
                self.s.cx = (n(1, 1) as u32 - 1).min(self.s.cols - 1);
            }
            'J' => self.erase_in_display(v.first().copied().unwrap_or(0)),
            'K' => self.erase_in_line(v.first().copied().unwrap_or(0)),
            'm' => self.sgr(&v),
            's' => self.s.saved = Some((self.s.cx, self.s.cy)),                                  // сохранить курсор
            'u' => { if let Some((x, y)) = self.s.saved { self.s.cx = x; self.s.cy = y; } }      // восстановить
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, _intermediates: &[u8], _ignore: bool, byte: u8) {
        match byte {
            b'7' => self.s.saved = Some((self.s.cx, self.s.cy)), // DECSC
            b'8' => { if let Some((x, y)) = self.s.saved { self.s.cx = x; self.s.cy = y; } } // DECRC
            b'c' => {                                            // RIS — полный сброс
                self.s.cx = 0;
                self.s.cy = 0;
                self.s.fg = self.s.default_fg;
                self.s.bg = self.s.default_bg;
                self.clear_cells(0, 0, self.s.cols - 1, self.s.rows - 1);
            }
            _ => {}
        }
    }
}

/// Покомпонентное сравнение цветов (у raylib::Color нет гарантии PartialEq).
fn color_eq(a: Color, b: Color) -> bool {
    a.r == b.r && a.g == b.g && a.b == b.b && a.a == b.a
}

/// 16 базовых ANSI-цветов (нормальные и яркие).
fn ansi16(idx: u16, bright: bool) -> Color {
    const N: [(u8, u8, u8); 8] = [
        (0, 0, 0), (170, 0, 0), (0, 170, 0), (170, 85, 0),
        (0, 0, 170), (170, 0, 170), (0, 170, 170), (170, 170, 170),
    ];
    const B: [(u8, u8, u8); 8] = [
        (85, 85, 85), (255, 85, 85), (85, 255, 85), (255, 255, 85),
        (85, 85, 255), (255, 85, 255), (85, 255, 255), (255, 255, 255),
    ];
    let (r, g, b) = if bright { B[(idx & 7) as usize] } else { N[(idx & 7) as usize] };
    Color::new(r, g, b, 255)
}

/// xterm 256-цветовая палитра → RGB.
fn color256(i: u16) -> Color {
    let i = i as u32;
    if i < 16 {
        return ansi16((i & 7) as u16, i >= 8);
    }
    if (16..=231).contains(&i) {
        let i = i - 16;
        let lvl = |v: u32| -> u8 { if v == 0 { 0 } else { (55 + 40 * v) as u8 } };
        return Color::new(lvl(i / 36 % 6), lvl(i / 6 % 6), lvl(i % 6), 255);
    }
    // 232..=255 — оттенки серого
    let g = (8 + 10 * (i - 232)) as u8;
    Color::new(g, g, g, 255)
}
