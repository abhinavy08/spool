//! Embeds Spool's icon into the Windows `.exe`, so Explorer, the taskbar and
//! Alt-Tab show it. The icon is drawn by the same code the app uses at run time.

#[allow(dead_code, reason = "build.rs uses only the .ico part of the module")]
#[path = "src/icon.rs"]
mod icon;

use std::path::PathBuf;

fn main() {
    println!("cargo::rerun-if-changed=src/icon.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let Some(out) = std::env::var_os("OUT_DIR").map(PathBuf::from) else {
        return;
    };
    let sizes = [16, 20, 24, 32, 40, 48, 64, 256];
    let ico = icon::ico(&sizes.map(icon::app_icon));
    let ico_path = out.join("spool.ico");
    let rc_path = out.join("spool.rc");
    // rc files want forward slashes (or doubled backslashes) in paths.
    let rc = format!(
        "1 ICON \"{}\"\n",
        ico_path.display().to_string().replace('\\', "/")
    );
    let written = std::fs::write(&ico_path, ico).and_then(|()| std::fs::write(&rc_path, rc));
    if let Err(err) = written {
        println!("cargo::warning=couldn't write the icon resource: {err}");
        return;
    }
    // A missing resource compiler (cross-checking from another OS) only costs
    // the icon; the program itself is unaffected.
    match embed_resource::compile(&rc_path, embed_resource::NONE) {
        embed_resource::CompilationResult::Ok | embed_resource::CompilationResult::NotWindows => {}
        other => println!("cargo::warning=the .exe will have no icon ({other})"),
    }
}
