//! Gives cube.exe its icon (icon/cube.ico, drawn from icon/cube.svg).
//!
//! Mach-O and ELF binaries have nowhere to keep an icon, so only Windows gets
//! one. The icon goes in as a compiled resource (.res) that this script writes
//! itself and hands to the MSVC linker, so no resource compiler is needed on
//! any host. Other Windows toolchains (gnu) build without it.
//!
//! To change the icon, edit cube.svg and render it into cube.ico at 16, 24,
//! 32, 48, 64, 128 and 256 px (PNG for 64 px and up keeps the file small).

use std::{env, fs, path::PathBuf};

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const EN_US: u16 = 0x0409;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=icon/cube.ico");
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os != "windows" || target_env != "msvc" {
        return;
    }
    let ico = fs::read("icon/cube.ico").expect("read icon/cube.ico");
    let res = icon_res(&ico).expect("icon/cube.ico is not an icon file");
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("cube-icon.res");
    fs::write(&out, res).expect("write cube-icon.res");
    // link.exe and lld-link take a .res as an input like any object file.
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

/// Turns an .ico file into a .res holding one icon group (id 1, which
/// Explorer shows) and its images (ids 1..), as rc.exe would.
fn icon_res(ico: &[u8]) -> Option<Vec<u8>> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(ico.get(at..at + 2)?.try_into().ok()?));
    let u32_at = |at: usize| Some(u32::from_le_bytes(ico.get(at..at + 4)?.try_into().ok()?));
    if u16_at(0)? != 0 || u16_at(2)? != 1 {
        return None;
    }
    let count = u16_at(4)?;
    let mut res = Vec::new();
    // A .res starts with an empty entry that marks it as 32-bit.
    entry(&mut res, 0, 0, 0, &[]);
    let mut group = Vec::new();
    group.extend_from_slice(&ico[..6]);
    for i in 0..count {
        let dir = 6 + 16 * usize::from(i);
        let size = u32_at(dir + 8)?;
        let offset = u32_at(dir + 12)?;
        let image = ico.get(offset as usize..offset.checked_add(size)? as usize)?;
        let id = i + 1;
        entry(&mut res, RT_ICON, id, 0x1010, image);
        // The group's entries are the file's, with an id in place of the offset.
        group.extend_from_slice(ico.get(dir..dir + 12)?);
        group.extend_from_slice(&id.to_le_bytes());
    }
    entry(&mut res, RT_GROUP_ICON, 1, 0x1030, &group);
    Some(res)
}

/// One resource with a numbered type and name: a 32-byte header, then the
/// data padded to 4 bytes.
fn entry(res: &mut Vec<u8>, kind: u16, id: u16, flags: u16, data: &[u8]) {
    let lang = if kind == 0 { 0 } else { EN_US };
    res.extend_from_slice(&(data.len() as u32).to_le_bytes());
    res.extend_from_slice(&32u32.to_le_bytes());
    for ordinal in [kind, id] {
        res.extend_from_slice(&0xffffu16.to_le_bytes());
        res.extend_from_slice(&ordinal.to_le_bytes());
    }
    res.extend_from_slice(&0u32.to_le_bytes()); // data version
    res.extend_from_slice(&flags.to_le_bytes());
    res.extend_from_slice(&lang.to_le_bytes());
    res.extend_from_slice(&0u32.to_le_bytes()); // version
    res.extend_from_slice(&0u32.to_le_bytes()); // characteristics
    res.extend_from_slice(data);
    res.resize(res.len().next_multiple_of(4), 0);
}
