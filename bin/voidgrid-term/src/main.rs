//! voidgrid-term — эмулятор терминала на движке VoidGrid.
//!
//! Фаза 0: окно + полноэкранный буфер из манифеста.
//! Фаза 1: запуск PowerShell через ConPTY, его вывод дренируется в главный
//!         цикл и печатается в буфер «как есть». ANSI/VT escape-коды на этом
//!         этапе ещё не разбираются (Фаза 2) и будут видны как мусорные
//!         символы — это нормально, цель фазы: убедиться, что байты текут.
//! Фаза 2: ANSI/VT интерпретатор (vte) разбирает escape-коды в грид (vt.rs).
//! Фаза 4: CRT-шейдеры (scanline + chromatic) поверх буфера терминала.
//!
//! Ресурсы (`res/`) ищутся автоматически — рядом с .exe, на два уровня выше
//! (корень проекта) или в текущей директории, см. `find_res_dir`.

// В release прячем консольное окно (GUI-приложение) — иначе Windows открывает
// вторую, консольную, рамку рядом с окном терминала. В debug консоль оставляем
// для логов raylib и паник.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod pty;
mod vt;

use raylib::prelude::*;

use voidgrid::hierarchy::Hierarchy;
use voidgrid::pack_loader::PackLoader;
use voidgrid::VoidGrid;

use pty::Pty;
use vt::Term;

const COLS: u32 = 80;
const ROWS: u32 = 24;

/// Иконка окна (панель задач + угол окна). Зашита в бинарь, чтобы не зависеть
/// от внешних файлов. 256×256 PNG.
const WINDOW_ICON_PNG: &[u8] = include_bytes!("../voidterm.png");

/// Найти папку `res` независимо от рабочей директории: рядом с .exe, на два
/// уровня выше .exe (target/<profile>/ -> корень проекта) и в CWD. Возвращаем
/// первый путь, где есть `term_manifest.toml`; иначе "res" (упадёт с понятной
/// ошибкой).
fn find_res_dir() -> std::path::PathBuf {
    use std::path::PathBuf;
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("res")); // res рядом с .exe (дистрибутив)
            candidates.push(dir.join("..").join("..").join("res")); // корень проекта (dev)
        }
    }
    candidates.push(PathBuf::from("res")); // относительно CWD (cargo run)
    for c in &candidates {
        if c.join("term_manifest.toml").is_file() {
            return c.clone();
        }
    }
    PathBuf::from("res")
}

fn main() {
    // --- Окно ---
    let (mut rl, thread) = raylib::init()
        .size(800, 600)
        .title("VoidGrid Terminal")
        .resizable()
        .build();
    rl.set_target_fps(60);

    // Иконка окна (заголовок/угол + панель задач во время работы).
    if let Ok(icon) = Image::load_image_from_mem(".png", WINDOW_ICON_PNG) {
        rl.set_window_icon(&icon);
    }

    // --- Движок + ресурсы ---
    // Папку `res` ищем независимо от того, откуда запущен бинарь: рядом с .exe
    // (дистрибутив), на два уровня выше .exe (target/<profile>/ -> корень
    // проекта, т.е. двойной клик по собранному .exe) и в текущей директории
    // (cargo run / запуск из корня).
    let res_dir = find_res_dir();
    let mut vg = VoidGrid::new();
    let mut provider = voidgrid_resource_packs::DirProvider::new(res_dir);
    vg.init(&mut rl, &thread);

    let mut hierarchy = Hierarchy::new();
    let pack = PackLoader::load_pack(
        &mut vg,
        &mut hierarchy,
        &mut provider,
        "term_manifest.toml",
        &mut rl,
        &thread,
    )
    .expect("Не удалось загрузить term_manifest.toml (запущено из корня репозитория?)");

    let term_buf = pack.buffers["term_buf"];

    // Подгоняем окно под сетку COLS×ROWS по размеру тайла глифсета.
    let gs = vg.grids.get(term_buf).unwrap().glyphset();
    let (tile_w, tile_h) = vg.grids.assets.glyphset_size(gs).unwrap();
    rl.set_window_size((COLS * tile_w) as i32, (ROWS * tile_h) as i32);

    // ANSI/VT интерпретатор. Фосфорный цвет (CRT-стилистика), прозрачный фон
    // (сквозь него виден тёмный фон окна). По F2 переключается зелёный↔оранжевый.
    // Цвета как в aoc-void: зелёный точно из его basis.rhai — set_fg(0,255,127);
    // оранжевый сматчен по скриншоту монитора (#FF6600).
    const PHOSPHOR_GREEN: Color = Color::new(0, 255, 127, 255);
    const PHOSPHOR_AMBER: Color = Color::new(255, 102, 0, 255);
    // Фон инверсии для зелёного — приглушён до ~0.85 от полного цвета (свечение
    // ∝ цвет², т.е. ~−28% bloom против полного; два шага по ~15%). Меньше
    // свечения у инвертированных блоков: ошибки/выделение/курсор. У оранжевого —
    // без изменений (фон инверсии = сам цвет).
    const PHOSPHOR_GREEN_INV: Color = Color::new(0, 216, 108, 255);
    // Фон окна (и «прорезь» глифа под курсором/выделением в реверс-видео).
    const WINDOW_BG: Color = Color::new(8, 8, 8, 255);
    let default_bg = Color::BLANK;
    let mut green_active = true;
    // primary — выбранный фосфор; PHOSPHOR_GREEN_INV — фон инверсии (тусклее);
    // WINDOW_BG — «прорезь» глифа в реверс-видео.
    let mut term = Term::new(term_buf, COLS, ROWS, PHOSPHOR_GREEN, PHOSPHOR_GREEN_INV, WINDOW_BG, default_bg);

    // CRT-шейдеры (scanline + chromatic) подключены к term_buf в манифесте.
    // scanline.fs питается auto-uniform'ами (time/resolution), а chromatic.fs
    // ждёт uniform `offset` (смещение каналов в пикселях) от приложения —
    // движок его автоматически не выставляет, поэтому шлём сами каждый кадр.
    // load_shader возвращает уже закешированный ключ (тот же, что подцепил
    // манифест), повторной загрузки не происходит.
    let chromatic = vg
        .grids
        .assets
        .load_shader(&mut provider, &mut rl, &thread, "assets/chromatic.fs")
        .expect("Не удалось получить ключ chromatic-шейдера");

    // glow.fs: силу ореола (`bloomIntensity`) задаём отдельно для каждого цвета.
    // Оранжевому даём на 10% больше зелёного.
    const GLOW_GREEN: f32 = 1.4;
    const GLOW_AMBER: f32 = GLOW_GREEN * 1.1;
    let glow = vg
        .grids
        .assets
        .load_shader(&mut provider, &mut rl, &thread, "assets/glow.fs")
        .expect("Не удалось получить ключ glow-шейдера");
    vg.grids.assets.set_shader_float(glow, "bloomIntensity", GLOW_GREEN);

    // --- Запуск PowerShell через ConPTY ---
    let mut pty = Pty::spawn(COLS as u16, ROWS as u16)
        .expect("Не удалось запустить PowerShell через ConPTY");
    println!("PowerShell запущен через ConPTY ({}x{})", COLS, ROWS);
    println!("F2 — переключить фосфор (зелёный ↔ оранжевый)");

    // --- Главный цикл ---
    while !rl.window_should_close() {
        // F2 — переключение фосфора на лету (зелёный ↔ оранжевый). Весь текст
        // (и инвертированные ошибки/выделение) перекрашивается в новый цвет.
        if rl.is_key_pressed(KeyboardKey::KEY_F2) {
            green_active = !green_active;
            let (primary, invert_bg, glow_amt) = if green_active {
                (PHOSPHOR_GREEN, PHOSPHOR_GREEN_INV, GLOW_GREEN)
            } else {
                (PHOSPHOR_AMBER, PHOSPHOR_AMBER, GLOW_AMBER)
            };
            term.set_color(&mut vg.grids, primary, invert_bg);
            vg.grids.assets.set_shader_float(glow, "bloomIntensity", glow_amt);
        }

        // --- Ввод с клавиатуры -> PowerShell (Phase 3) ---
        let ctrl = rl.is_key_down(KeyboardKey::KEY_LEFT_CONTROL)
            || rl.is_key_down(KeyboardKey::KEY_RIGHT_CONTROL);
        let shift = rl.is_key_down(KeyboardKey::KEY_LEFT_SHIFT)
            || rl.is_key_down(KeyboardKey::KEY_RIGHT_SHIFT);

        // Очередь «нажатых клавиш» осушаем каждый кадр (иначе при Ctrl всплыл бы
        // бэклог). При зажатом Ctrl буква -> управляющий байт: Ctrl+C=0x03,
        // Ctrl+L=0x0C, Ctrl+D=0x04 и т.д. (код KEY_A..KEY_Z == ASCII 'A'..'Z').
        while let Some(key) = rl.get_key_pressed() {
            let code = key as u32;
            if ctrl && (65..=90).contains(&code) {
                term.clear_selection();
                pty.write_input(&[(code - 64) as u8]);
            }
        }

        // Печатные символы (Unicode, с учётом раскладки и Shift). Очередь тоже
        // осушаем всегда; при Ctrl символы не шлём — это комбинации, не текст.
        while let Some(ch) = rl.get_char_pressed() {
            if !ctrl {
                term.clear_selection();
                let mut buf = [0u8; 4];
                pty.write_input(ch.encode_utf8(&mut buf).as_bytes());
            }
        }

        // Стрелки: Shift+стрелка выделяет текст (в PTY не шлём), обычная стрелка
        // идёт в PowerShell (история/редактирование строки) и снимает выделение.
        const ARROWS: &[(KeyboardKey, char, &[u8])] = &[
            (KeyboardKey::KEY_UP, 'A', b"\x1b[A"),
            (KeyboardKey::KEY_DOWN, 'B', b"\x1b[B"),
            (KeyboardKey::KEY_RIGHT, 'C', b"\x1b[C"),
            (KeyboardKey::KEY_LEFT, 'D', b"\x1b[D"),
        ];
        for &(key, dir, seq) in ARROWS {
            if rl.is_key_pressed(key) || rl.is_key_pressed_repeat(key) {
                if shift {
                    term.extend_selection(dir);
                } else {
                    term.clear_selection();
                    pty.write_input(seq);
                }
            }
        }

        // Прочие спец-клавиши -> VT-последовательности (с авто-повтором).
        // Backspace шлём как DEL (0x7f) — то, что ждёт PSReadLine под ConPTY.
        const SPECIAL: &[(KeyboardKey, &[u8])] = &[
            (KeyboardKey::KEY_ENTER, b"\r"),
            (KeyboardKey::KEY_KP_ENTER, b"\r"),
            (KeyboardKey::KEY_BACKSPACE, b"\x7f"),
            (KeyboardKey::KEY_TAB, b"\t"),
            (KeyboardKey::KEY_ESCAPE, b"\x1b"),
            (KeyboardKey::KEY_HOME, b"\x1b[H"),
            (KeyboardKey::KEY_END, b"\x1b[F"),
            (KeyboardKey::KEY_DELETE, b"\x1b[3~"),
            (KeyboardKey::KEY_PAGE_UP, b"\x1b[5~"),
            (KeyboardKey::KEY_PAGE_DOWN, b"\x1b[6~"),
        ];
        for &(key, seq) in SPECIAL {
            if rl.is_key_pressed(key) || rl.is_key_pressed_repeat(key) {
                term.clear_selection();
                pty.write_input(seq);
            }
        }

        // Дренируем вывод PowerShell за этот кадр и прогоняем через VT-парсер.
        while let Some(bytes) = pty.try_recv() {
            term.feed(&mut vg.grids, &bytes);
        }

        // chromatic.fs сдвигает только R/B каналы, а текст почти монохромный
        // (доминирующий канал не двигается), поэтому фринджинг слабый — берём
        // заметный «дышащий» размах ~1.5..3.5 px, иначе на глаз эффекта нет.
        let aberration = (vg.renderer.shader_time() * 2.0).sin() * 1.0 + 2.5;
        vg.grids.assets.set_shader_float(chromatic, "offset", aberration);

        // Собираем список отрисовки из иерархии.
        let render_list = hierarchy.collect_render_list(|b| {
            if let Some(buf) = vg.grids.get(b) {
                if let Some((tw, th)) = vg.grids.assets.glyphset_size(buf.glyphset()) {
                    return (buf.w, buf.h, tw, th);
                }
            }
            (0, 0, 1, 1)
        });

        // Курсор/выделение: накладываем реверс-видео overlay перед отрисовкой
        // (он запекается в текстуру и тоже светится через шейдеры), затем
        // восстанавливаем перекрытые ячейки.
        let blink_on = (vg.renderer.shader_time() * 2.0) as i64 % 2 == 0;
        term.apply_overlay(&mut vg.grids, blink_on);

        vg.render_offscreen(&mut rl, &thread, &render_list);

        {
            let mut d = rl.begin_drawing(&thread);
            d.clear_background(WINDOW_BG);
            vg.draw(&mut d, &render_list);
        }

        term.clear_overlay(&mut vg.grids);
    }
}
