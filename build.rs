fn main() {
    #[cfg(windows)]
    {
        // Chỉ compile winresource trên Windows target
        let mut res = winresource::WindowsResource::new();
        // Nếu có icon.ico trong assets/ thì nhúng vào exe
        if std::path::Path::new("assets/icon.ico").exists() {
            res.set_icon("assets/icon.ico");
        }
        res.set("ProductName", "Tool To Khai HQ");
        res.set("FileDescription", "To Khai Automation Tool");
        res.set("CompanyName", "Your Company");
        let _ = res.compile();
    }
}
