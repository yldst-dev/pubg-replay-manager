use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const ICON_SIZES: &[u32] = &[16, 24, 32, 48, 64, 128, 256];

fn main() {
    println!("cargo:rerun-if-changed=assets/app-icon.svg");
    println!("cargo:rerun-if-changed=build.rs");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let svg_path = manifest_dir.join("assets").join("app-icon.svg");
    let svg_bytes = fs::read(&svg_path).expect("failed to read assets/app-icon.svg");

    let opts = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_data(&svg_bytes, &opts)
        .expect("failed to parse assets/app-icon.svg");

    // 1. Render crisp multi-resolution PNG frames for Windows .ico + 32x32 RGBA fallback for tray
    let mut png_frames: Vec<(u32, Vec<u8>)> = Vec::with_capacity(ICON_SIZES.len());
    for &size in ICON_SIZES {
        let mut pixmap =
            resvg::tiny_skia::Pixmap::new(size, size).expect("failed to allocate pixmap");
        let sx = size as f32 / tree.size().width();
        let sy = size as f32 / tree.size().height();
        let transform = resvg::tiny_skia::Transform::from_scale(sx, sy);
        resvg::render(&tree, transform, &mut pixmap.as_mut());

        if size == 32 {
            // Convert premultiplied RGBA from tiny_skia to straight RGBA for tray_icon fallback
            let mut straight = Vec::with_capacity((size * size * 4) as usize);
            for px in pixmap.pixels() {
                let c = px.demultiply();
                straight.push(c.red());
                straight.push(c.green());
                straight.push(c.blue());
                straight.push(c.alpha());
            }
            fs::write(out_dir.join("app-icon-32.rgba"), &straight)
                .expect("failed to write app-icon-32.rgba");
        }

        let png = pixmap.encode_png().expect("failed to encode icon PNG");
        png_frames.push((size, png));
    }

    // 2. Pack all PNG frames into a standard multi-resolution Windows ICO file
    let ico_bytes = build_png_ico(&png_frames);
    let ico_path = out_dir.join("app-icon.ico");
    fs::write(&ico_path, &ico_bytes).expect("failed to write app-icon.ico");

    // 3. On Windows targets, compile Win32 Resource ID 1 (`1 ICON`) + VersionInfo with rc.exe
    //    and link directly into the standalone `pubg-replay-manager.exe` binary.
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "windows" {
        let rc_path = out_dir.join("app-icon.rc");
        let res_path = out_dir.join("app-icon.res");
        let rc_content = r#"1 ICON "app-icon.ico"

1 VERSIONINFO
FILEVERSION     1,0,0,0
PRODUCTVERSION  1,0,0,0
FILEFLAGSMASK   0x3fL
FILEFLAGS       0x0L
FILEOS          0x40004L
FILETYPE        0x1L
FILESUBTYPE     0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "FileDescription",  "PUBG Replay Manager"
            VALUE "FileVersion",      "1.0.0.0"
            VALUE "InternalName",     "pubg-replay-manager"
            VALUE "OriginalFilename", "pubg-replay-manager.exe"
            VALUE "ProductName",      "PUBG Replay Manager"
            VALUE "ProductVersion",   "1.0.0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#;
        fs::write(&rc_path, rc_content).expect("failed to write app-icon.rc");

        let rc_exe = find_rc_exe().expect("rc.exe not found in PATH or Windows SDK");
        let status = Command::new(&rc_exe)
            .arg("/nologo")
            .arg("/fo")
            .arg(&res_path)
            .arg(&rc_path)
            .current_dir(&out_dir)
            .status()
            .expect("failed to invoke rc.exe");
        assert!(status.success(), "rc.exe failed with status {status}");

        println!(
            "cargo:rustc-link-arg-bin=pubg-replay-manager={}",
            res_path.display()
        );
    }
}

fn build_png_ico(frames: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let count = frames.len() as u16;
    let header_size = 6usize + (frames.len() * 16);
    let total_payload: usize = frames.iter().map(|(_, b)| b.len()).sum();
    let mut out = Vec::with_capacity(header_size + total_payload);

    // ICONDIR header: reserved=0, type=1 (ICO), count
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());

    let mut offset = header_size as u32;
    for (size, png) in frames {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        out.push(dim); // bWidth
        out.push(dim); // bHeight
        out.push(0); // bColorCount
        out.push(0); // bReserved
        out.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        out.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        out.extend_from_slice(&(png.len() as u32).to_le_bytes()); // dwBytesInRes
        out.extend_from_slice(&offset.to_le_bytes()); // dwImageOffset
        offset += png.len() as u32;
    }

    for (_, png) in frames {
        out.extend_from_slice(png);
    }
    out
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let cand = dir.join("rc.exe");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    if let (Ok(sdk_dir), Ok(sdk_ver)) = (env::var("WindowsSdkDir"), env::var("WindowsSDKVersion")) {
        let ver = sdk_ver.trim_end_matches(['\\', '/']);
        let cand = Path::new(&sdk_dir)
            .join("bin")
            .join(ver)
            .join("x64")
            .join("rc.exe");
        if cand.is_file() {
            return Some(cand);
        }
    }
    if let Ok(profile) = env::var("USERPROFILE") {
        let cand = Path::new(&profile)
            .join(".msvc")
            .join("SDK")
            .join("bin")
            .join("10.0.26100.0")
            .join("x64")
            .join("rc.exe");
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}
