use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../icons/scholarfs.ico");

    // 仅为 Windows 目标嵌入资源；其他平台跳过
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").expect("缺少 CARGO_MANIFEST_DIR");
    let icon = Path::new(&manifest_dir)
        .join("../../icons/scholarfs.ico")
        .canonicalize()
        .expect("找不到 icons/scholarfs.ico");

    let mut resource = winresource::WindowsResource::new();
    // winresource 默认资源 ID 为 1，与 GPUI Windows 后端的 LoadImageW(..., 1) 对齐
    resource.set_icon(&icon.to_string_lossy());
    resource.set("ProductName", "索栈 ScholarFS");
    resource.set("FileDescription", "索栈 ScholarFS 学术文献库");
    resource.set("LegalCopyright", "索栈 ScholarFS");
    resource.set("ProductVersion", env!("CARGO_PKG_VERSION"));
    resource.set("FileVersion", env!("CARGO_PKG_VERSION"));
    resource
        .compile()
        .expect("编译 Windows 图标资源失败，请确认已安装 Windows SDK（rc.exe）");
}
