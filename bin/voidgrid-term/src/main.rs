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
//! ВАЖНО: запускать из корня репозитория (где лежит папка `res`),
//!        т.к. ресурсы грузятся по относительному пути "res".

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

fn main() {
    // --- Окно ---
    let (mut rl, thread) = raylib::init()
        .size(800, 600)
        .title("VoidGrid Terminal")
        .resizable()
        .build();
    rl.set_target_fps(60);

    // --- Движок + ресурсы ---
    let mut vg = VoidGrid::new();
    let mut provider = voidgrid_resource_packs::DirProvider::new("res");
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
    let default_bg = Color::BLANK;
    let mut green_active = true;
    let mut term = Term::new(term_buf, COLS, ROWS, PHOSPHOR_GREEN, default_bg);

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

    // glow.fs: силу ореола (`bloomIntensity`) задаём отдельно для каждого цвета —
    // зелёный фосфор сам по себе яркий (luma~0.75), оранжевый тусклее (luma~0.5),
    // поэтому зелёному даём меньше свечения, оранжевому больше.
    const GLOW_GREEN: f32 = 1.4;
    const GLOW_AMBER: f32 = 2.8;
    let glow = vg
        .grids
        .assets
        .load_shader(&mut provider, &mut rl, &thread, "assets/glow.fs")
        .expect("Не удалось получить ключ glow-шейдера");
    vg.grids.assets.set_shader_float(glow, "bloomIntensity", GLOW_GREEN);

    // --- Запуск PowerShell через ConPTY ---
    let pty = Pty::spawn(COLS as u16, ROWS as u16)
        .expect("Не удалось запустить PowerShell через ConPTY");
    println!("PowerShell запущен через ConPTY ({}x{})", COLS, ROWS);
    println!("F2 — переключить фосфор (зелёный ↔ оранжевый)");

    // --- Главный цикл ---
    while !rl.window_should_close() {
        // F2 — переключение фосфорного цвета на лету (зелёный ↔ оранжевый).
        if rl.is_key_pressed(KeyboardKey::KEY_F2) {
            green_active = !green_active;
            let (fg, glow_amt) = if green_active {
                (PHOSPHOR_GREEN, GLOW_GREEN)
            } else {
                (PHOSPHOR_AMBER, GLOW_AMBER)
            };
            term.set_phosphor(&mut vg.grids, fg);
            vg.grids.assets.set_shader_float(glow, "bloomIntensity", glow_amt);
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

        vg.render_offscreen(&mut rl, &thread, &render_list);

        {
            let mut d = rl.begin_drawing(&thread);
            d.clear_background(Color::new(8, 8, 8, 255));
            vg.draw(&mut d, &render_list);
        }
    }
}
