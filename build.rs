fn main() {
    slint_build::compile("ui/app.slint").unwrap();
    winresource::WindowsResource::new().set_icon("ui/img/icon.ico").set("ProductName", "Oxide").set("FileDescription", "Oxide").compile().unwrap();
}
