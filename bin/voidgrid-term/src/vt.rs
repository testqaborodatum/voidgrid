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
    /// Основной фосфорный цвет (выбранный). Терминал монохромный — весь текст
    /// печатается им; «ошибки» рисуются реверс-видео.
    primary: Color,
    /// Фон ЛЮБОЙ инверсии (ошибка/выделение/курсор). Обычно = primary, но может
    /// быть чуть тусклее, чтобы у инвертированных блоков было меньше свечения.
    invert_bg: Color,
    /// Цвет «прорези» глифа в реверс-видео (= фон окна).
    dark: Color,
    default_bg: Color,
    /// Текущий режим печати: false — обычный (фосфор на прозрачном), true —
    /// ошибка: инверсия (фон=фосфор, глиф=dark). Включается на «красный» SGR.
    inverse: bool,
    saved: Option<(u32, u32)>,
    /// Видимость курсора (DECTCEM, ?25h/l).
    cursor_visible: bool,
    /// Выделение Shift+стрелками: (якорь, голова) в линейных индексах y*cols+x.
    sel: Option<(usize, usize)>,
    /// Ячейки, перекрытые overlay (курсор/выделение), для восстановления
    /// после отрисовки кадра.
    overlay: Vec<(u32, u32, Character)>,
}

impl Term {
    pub fn new(
        buf: BufferKey,
        cols: u32,
        rows: u32,
        primary: Color,
        invert_bg: Color,
        dark: Color,
        default_bg: Color,
    ) -> Self {
        Self {
            parser: Parser::new(),
            state: TermState {
                buf,
                cols,
                rows,
                cx: 0,
                cy: 0,
                primary,
                invert_bg,
                dark,
                default_bg,
                inverse: false,
                saved: None,
                cursor_visible: true,
                sel: None,
                overlay: Vec::new(),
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

    /// Сменить фосфорную пару (основной цвет + фон инверсии) на лету и
    /// перекрасить уже выведенное: обычный текст несёт цвет в fcolor,
    /// инвертированные ячейки (ошибки/выделение) — в bcolor.
    pub fn set_color(&mut self, grids: &mut Grids, primary: Color, invert_bg: Color) {
        let (old_p, old_i) = (self.state.primary, self.state.invert_bg);
        self.state.primary = primary;
        self.state.invert_bg = invert_bg;

        let (w, h, buf) = (self.state.cols, self.state.rows, self.state.buf);
        for y in 0..h {
            for x in 0..w {
                if let Some(mut c) = grids.get(buf).and_then(|b| b.get(x, y)) {
                    if color_eq(c.fcolor, old_p) {
                        c.fcolor = primary;
                    } else if color_eq(c.bcolor, old_i) {
                        c.bcolor = invert_bg;
                    } else {
                        continue;
                    }
                    grids.set_char(buf, x, y, c);
                }
            }
        }
    }

    /// Расширить выделение Shift+стрелкой. При первом нажатии якорь ставится
    /// в текущую позицию курсора. `dir`: 'A' вверх, 'B' вниз, 'C' вправо,
    /// 'D' влево (как в CSI-стрелках).
    pub fn extend_selection(&mut self, dir: char) {
        let cols = self.state.cols as usize;
        let max_idx = (self.state.cols * self.state.rows).saturating_sub(1) as usize;
        let cursor_idx = (self.state.cy * self.state.cols + self.state.cx) as usize;

        let (anchor, head) = self.state.sel.unwrap_or((cursor_idx, cursor_idx));
        let new_head = match dir {
            'D' => head.saturating_sub(1),
            'C' => (head + 1).min(max_idx),
            'A' => head.saturating_sub(cols),
            'B' => (head + cols).min(max_idx),
            _ => head,
        };
        self.state.sel = Some((anchor, new_head));
    }

    /// Снять выделение (любой ввод, кроме Shift+стрелок).
    pub fn clear_selection(&mut self) {
        self.state.sel = None;
    }

    /// Наложить overlay перед отрисовкой кадра: при активном выделении —
    /// реверс-видео по диапазону, иначе мигающий блок-курсор. Под перекрытыми
    /// ячейками сохраняем оригиналы — вернуть их надо [`Self::clear_overlay`].
    pub fn apply_overlay(&mut self, grids: &mut Grids, blink_on: bool) {
        let cells = self.state.cols * self.state.rows;
        if let Some((a, h)) = self.state.sel {
            let (lo, hi) = (a.min(h), a.max(h));
            for idx in lo..=hi.min(cells.saturating_sub(1) as usize) {
                let x = (idx as u32) % self.state.cols;
                let y = (idx as u32) / self.state.cols;
                self.reverse_cell(grids, x, y);
            }
        } else if self.state.cursor_visible && blink_on {
            let x = self.state.cx.min(self.state.cols - 1);
            let y = self.state.cy.min(self.state.rows - 1);
            self.reverse_cell(grids, x, y);
        }
    }

    /// Перекрасить ячейку в реверс-видео (фон = фосфор, глиф тёмный), сохранив
    /// оригинал для восстановления.
    fn reverse_cell(&mut self, grids: &mut Grids, x: u32, y: u32) {
        let buf = self.state.buf;
        if let Some(under) = grids.get(buf).and_then(|b| b.get(x, y)) {
            let mut block = under.clone();
            block.bcolor = self.state.invert_bg;
            block.fcolor = self.state.dark;
            self.state.overlay.push((x, y, under));
            grids.set_char(buf, x, y, block);
        }
    }

    /// Вернуть все ячейки, перекрытые overlay (после отрисовки кадра).
    pub fn clear_overlay(&mut self, grids: &mut Grids) {
        for (x, y, under) in self.state.overlay.drain(..) {
            grids.set_char(self.state.buf, x, y, under);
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
        Character::new(32, 0, self.s.primary, self.s.default_bg)
    }

    fn put_char(&mut self, ch: char) {
        // Авто-перенос на границе строки.
        if self.s.cx >= self.s.cols {
            self.s.cx = 0;
            self.line_feed();
        }
        // Обычный текст: фосфор на прозрачном. Ошибка (inverse): реверс-видео —
        // фон=invert_bg, глиф=dark (как выделение).
        let c = if self.s.inverse {
            Character::new(ch as u32, 0, self.s.dark, self.s.invert_bg)
        } else {
            Character::new(ch as u32, 0, self.s.primary, self.s.default_bg)
        };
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

    /// SGR в монохромной модели: весь текст рисуется основным фосфором, и
    /// только «красный» (ошибки PowerShell) включает инверсию — реверс-видео
    /// тем же цветом. Конкретные цвета и фон игнорируем.
    fn sgr(&mut self, v: &[u16]) {
        if v.is_empty() {
            self.s.inverse = false;
            return;
        }
        let mut i = 0;
        while i < v.len() {
            match v[i] {
                0 | 39 => self.s.inverse = false,
                31 | 91 => self.s.inverse = true,                // красный -> ошибка
                30 | 32..=37 | 90 | 92..=97 => self.s.inverse = false,
                38 => {
                    if let Some(&kind) = v.get(i + 1) {
                        if kind == 5 && i + 2 < v.len() {
                            let n = v[i + 2];
                            self.s.inverse = n == 1 || n == 9;
                            i += 3;
                            continue;
                        } else if kind == 2 && i + 4 < v.len() {
                            let (r, g, b) = (v[i + 2], v[i + 3], v[i + 4]);
                            self.s.inverse = r >= 128 && r > g + 40 && r > b + 40;
                            i += 5;
                            continue;
                        }
                    }
                }
                // фоновые коды (40-49, 100-107, 48) и атрибуты — игнорируем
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
        // Приватные режимы (DEC). Обрабатываем видимость курсора (?25h/l);
        // остальное (alt-screen ?1049 и т.п.) пока игнорируем.
        if intermediates.first() == Some(&b'?') {
            if c == 'h' || c == 'l' {
                let show = c == 'h';
                for p in params.iter().map(|p| p.first().copied().unwrap_or(0)) {
                    if p == 25 {
                        self.s.cursor_visible = show;
                    }
                }
            }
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
                self.s.inverse = false;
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
