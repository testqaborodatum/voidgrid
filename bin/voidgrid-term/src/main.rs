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

    // ANSI/VT интерпретатор. Фосфорно-зелёный по умолчанию (CRT-стилистика),
    // прозрачный фон (сквозь него виден тёмный фон окна).
    let default_fg = Color::new(80, 240, 120, 255);
    let default_bg = Color::BLANK;
    let mut term = Term::new(term_buf, COLS, ROWS, default_fg, default_bg);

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

    // --- Запуск PowerShell через ConPTY ---
    let pty = Pty::spawn(COLS as u16, ROWS as u16)
        .expect("Не удалось запустить PowerShell через ConPTY");
    println!("PowerShell запущен через ConPTY ({}x{})", COLS, ROWS);

    // --- Главный цикл ---
    while !rl.window_should_close() {
        // Дренируем вывод PowerShell за этот кадр и прогоняем через VT-парсер.
        while let Some(bytes) = pty.try_recv() {
            term.feed(&mut vg.grids, &bytes);
        }

        // Лёгкое «дыхание» хроматической аберрации (~0.3..1.5 px) — заметно,
        // но не мешает читать текст. (В демо размах больше: *1.5 + 1.5.)
        // chromatic.fs сдвигает только R/B каналы, а текст почти чисто-зелёный
        // (доминирующий G не двигается), поэтому фринджинг проявляется слабо —
        // берём заметный размах ~1.5..3.5 px, иначе эффекта на глаз не видно.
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
