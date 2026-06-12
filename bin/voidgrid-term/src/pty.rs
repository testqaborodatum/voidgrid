//! ConPTY-мост: запускает PowerShell в псевдоконсоли и качает её вывод
//! в главный поток через канал. Запись ввода идёт обратно в мастер-конец PTY.
//!
//! Модель потоков повторяет демо voidgrid: блокирующее чтение вынесено в
//! фоновый поток, а raylib-цикл живёт на главном и только дренирует канал.

use std::io::{Read, Write};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use anyhow::{Context, Result};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};

/// Живая сессия PowerShell поверх ConPTY.
pub struct Pty {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    rx: Receiver<Vec<u8>>,
    /// Держим дочерний процесс живым: дроп прибьёт PowerShell.
    _child: Box<dyn Child + Send + Sync>,
}

impl Pty {
    /// Поднять PowerShell в PTY размером `cols` × `rows` (в символах).
    pub fn spawn(cols: u16, rows: u16) -> Result<Self> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .context("openpty failed")?;

        let cmd = CommandBuilder::new("powershell.exe");
        let child = pair
            .slave
            .spawn_command(cmd)
            .context("failed to spawn powershell.exe")?;

        // Slave-конец после спавна не нужен; дроп позволяет корректно
        // получить EOF на чтении, когда процесс завершится.
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().context("clone reader failed")?;
        let writer = pair.master.take_writer().context("take writer failed")?;

        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break, // EOF: процесс закрылся
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break; // приёмник (главный цикл) исчез
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self { master: pair.master, writer, rx, _child: child })
    }

    /// Забрать очередную порцию байт вывода, если есть (не блокирует).
    pub fn try_recv(&self) -> Option<Vec<u8>> {
        match self.rx.try_recv() {
            Ok(bytes) => Some(bytes),
            Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => None,
        }
    }

    /// Отправить байты ввода (нажатия клавиш) в PowerShell. (Подключается в Фазе 4.)
    #[allow(dead_code)]
    pub fn write_input(&mut self, bytes: &[u8]) {
        let _ = self.writer.write_all(bytes);
        let _ = self.writer.flush();
    }

    /// Сообщить PTY о новом размере (в символах) — PowerShell переформатирует вывод. (Подключается в Фазе 5.)
    #[allow(dead_code)]
    pub fn resize(&self, cols: u16, rows: u16) {
        let _ = self
            .master
            .resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
    }
}
