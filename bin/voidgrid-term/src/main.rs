//! voidgrid-term — эмулятор терминала на движке VoidGrid.
//!
//! Фаза 0: окно + полноэкранный буфер из манифеста.
//! Фаза 1: запуск PowerShell через ConPTY, его вывод дренируется в главный
//!         цикл и печатается в буфер «как есть». ANSI/VT escape-коды на этом
//!         этапе ещё не разбираются (Фаза 2) и будут видны как мусорные
//!         символы — это нормально, цель фазы: убедиться, что байты текут.
//!
//! ВАЖНО: запускать из корня репозитория (где лежит папка `res`),
//!        т.к. ресурсы грузятся по относительному пути "res".

mod pty;

use raylib::prelude::*;

use voidgrid::hierarchy::Hierarchy;
use voidgrid::pack_loader::PackLoader;
use voidgrid::terminal::Action;
use voidgrid::VoidGrid;

use pty::Pty;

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

    vg.terminal.register_buffers(pack.buffers.clone());
    let term_buf = pack.buffers["term_buf"];

    // Делаем буфер активным для печати (курсор в 0,0, цвета по умолчанию).
    vg.terminal.active_buffer = Some(term_buf);

    // Подгоняем окно под сетку COLS×ROWS по размеру тайла глифсета.
    let gs = vg.grids.get(term_buf).unwrap().glyphset();
    let (tile_w, tile_h) = vg.grids.assets.glyphset_size(gs).unwrap();
    rl.set_window_size((COLS * tile_w) as i32, (ROWS * tile_h) as i32);

    // --- Запуск PowerShell через ConPTY ---
    let pty = Pty::spawn(COLS as u16, ROWS as u16)
        .expect("Не удалось запустить PowerShell через ConPTY");
    println!("PowerShell запущен через ConPTY ({}x{})", COLS, ROWS);

    // --- Главный цикл ---
    while !rl.window_should_close() {
        // Дренируем вывод PowerShell за этот кадр.
        while let Some(bytes) = pty.try_recv() {
            // Phase 1: печать «как есть». Escape-последовательности тут ещё
            // не интерпретируются — это задача Phase 2 (vte-парсер).
            let text = String::from_utf8_lossy(&bytes).into_owned();
            vg.terminal
                .apply_action(&mut vg.grids, Action::PrintString(text));
        }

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
