// Встраивает иконку в .exe (Windows). На других платформах ничего не делает.
fn main() {
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("voidterm.ico");
        if let Err(e) = res.compile() {
            // Не валим сборку из-за иконки — просто предупреждаем.
            println!("cargo:warning=Не удалось встроить иконку: {e}");
        }
    }
    println!("cargo:rerun-if-changed=voidterm.ico");
}
