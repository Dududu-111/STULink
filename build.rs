//! Embed the real STULink application icon into the PE binary without any
//! external resource compiler.
//!
//! The build host only ships `rust-lld` (no `windres`/`rc.exe`), so this
//! script turns `assets/stulink.ico` into a tiny COFF object containing one
//! `.rsrc` section with RT_ICON frames and an RT_GROUP_ICON (id 1). The
//! linker resolves the ADDR32NB relocations to the raw icon bytes. Windows
//! then shows the branded icon in the title bar, taskbar, Alt+Tab and
//! Explorer/shortcuts instead of the generic "no image" placeholder.

use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;

fn u16le(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn u32le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

struct Frame {
    dir_width: u8,
    dir_height: u8,
    color_count: u8,
    planes: u16,
    bit_count: u16,
    data: Vec<u8>,
}

fn put_dir(buf: &mut Vec<u8>, at: usize, entries: &[(u32, u32, bool)]) {
    buf[at..at + 16].copy_from_slice(&[0u8; 16]);
    let n = entries.len() as u16;
    buf[at + 12..at + 14].copy_from_slice(&0u16.to_le_bytes()); // named entries
    buf[at + 14..at + 16].copy_from_slice(&n.to_le_bytes()); // id entries
    for (i, (id, target, is_dir)) in entries.iter().enumerate() {
        let p = at + 16 + i * 8;
        buf[p..p + 4].copy_from_slice(&id.to_le_bytes());
        let value = if *is_dir {
            0x8000_0000 | *target
        } else {
            *target
        };
        buf[p + 4..p + 8].copy_from_slice(&value.to_le_bytes());
    }
}

fn align4(v: usize) -> usize {
    (v + 3) & !3
}

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let ico_path = manifest.join("assets").join("stulink.ico");
    println!("cargo:rerun-if-changed=assets/stulink.ico");
    let ico = fs::read(&ico_path).expect("read assets/stulink.ico");

    // Parse the ICO directory into raw RT_ICON frames (DIB or PNG payloads).
    assert!(
        ico.len() >= 6 && ico[0] == 0 && ico[1] == 0 && ico[2] == 1 && ico[3] == 0,
        "invalid ICO header"
    );
    let count = u16le(&ico, 4) as usize;
    let mut frames: Vec<Frame> = Vec::with_capacity(count);
    for i in 0..count {
        let p = 6 + i * 16;
        assert!(p + 16 <= ico.len(), "truncated ICO directory");
        let dir_width = ico[p];
        let dir_height = ico[p + 1];
        let color_count = ico[p + 2];
        let planes = if u16le(&ico, p + 4) == 0 {
            1
        } else {
            u16le(&ico, p + 4)
        };
        let bit_count = u16le(&ico, p + 6);
        let size = u32le(&ico, p + 8) as usize;
        let off = u32le(&ico, p + 12) as usize;
        assert!(off + size <= ico.len(), "ICO frame out of bounds");
        frames.push(Frame {
            dir_width,
            dir_height,
            color_count,
            planes,
            bit_count,
            data: ico[off..off + size].to_vec(),
        });
    }
    assert!(!frames.is_empty(), "ICO has no frames");

    // RT_GROUP_ICON payload: resource ids are 1-based indices into RT_ICON.
    let mut group = Vec::with_capacity(6 + frames.len() * 14);
    group.extend_from_slice(&0u16.to_le_bytes());
    group.extend_from_slice(&1u16.to_le_bytes());
    group.extend_from_slice(&(frames.len() as u16).to_le_bytes());
    for (i, f) in frames.iter().enumerate() {
        group.push(f.dir_width);
        group.push(f.dir_height);
        group.push(f.color_count);
        group.push(0);
        group.extend_from_slice(&f.planes.to_le_bytes());
        group.extend_from_slice(&f.bit_count.to_le_bytes());
        group.extend_from_slice(&(f.data.len() as u32).to_le_bytes());
        group.extend_from_slice(&((i + 1) as u16).to_le_bytes());
    }

    // Lay out the directory tree first, then one 16-byte data entry per
    // resource, then aligned raw payloads. All offsets are relative to root.
    // Resource root: 2 type entries. Each type dir: 16-byte header + entries.
    // RT_ICON (3): one name dir per frame, each with one language entry.
    // RT_GROUP_ICON (14): one name dir (id 1) with one language entry.
    let dir_icon = 16 + 2 * 8;
    let mut cursor = dir_icon + 16 + frames.len() * 8;
    let dir_group = cursor;
    cursor += 24;
    let mut name_icons: Vec<usize> = Vec::with_capacity(frames.len());
    for _ in 0..frames.len() {
        name_icons.push(cursor);
        cursor += 24;
    }
    let name_group = cursor;
    cursor += 24;
    let mut data_icons: Vec<usize> = Vec::with_capacity(frames.len());
    for _ in 0..frames.len() {
        data_icons.push(cursor);
        cursor += 16;
    }
    let data_group = cursor;
    cursor += 16;

    let mut raw_icons: Vec<usize> = Vec::with_capacity(frames.len());
    let mut raw_cursor = align4(cursor);
    for f in &frames {
        raw_icons.push(raw_cursor);
        raw_cursor = align4(raw_cursor + f.data.len());
    }
    let raw_group = raw_cursor;
    let raw_size = align4(raw_group + group.len());
    let mut r = vec![0u8; raw_size];

    let root_entries = vec![
        (3u32, dir_icon as u32, true),
        (14u32, dir_group as u32, true),
    ];
    put_dir(&mut r, 0, &root_entries);
    let icon_entries: Vec<(u32, u32, bool)> = (0..frames.len())
        .map(|i| ((i + 1) as u32, name_icons[i] as u32, true))
        .collect();
    put_dir(&mut r, dir_icon, &icon_entries);
    for i in 0..frames.len() {
        put_dir(
            &mut r,
            name_icons[i],
            &[(0x0409, data_icons[i] as u32, false)],
        );
    }
    put_dir(&mut r, dir_group, &[(1, name_group as u32, true)]);
    put_dir(&mut r, name_group, &[(0x0409, data_group as u32, false)]);

    let mut relocs: Vec<(u32, u32)> = Vec::with_capacity(frames.len() + 1);
    for (i, f) in frames.iter().enumerate() {
        r[data_icons[i]..data_icons[i] + 4].copy_from_slice(&(raw_icons[i] as u32).to_le_bytes());
        r[data_icons[i] + 4..data_icons[i] + 8]
            .copy_from_slice(&(f.data.len() as u32).to_le_bytes());
        r[raw_icons[i]..raw_icons[i] + f.data.len()].copy_from_slice(&f.data);
        relocs.push((data_icons[i] as u32, raw_icons[i] as u32));
    }
    r[data_group..data_group + 4].copy_from_slice(&(raw_group as u32).to_le_bytes());
    r[data_group + 4..data_group + 8].copy_from_slice(&(group.len() as u32).to_le_bytes());
    r[raw_group..raw_group + group.len()].copy_from_slice(&group);
    relocs.push((data_group as u32, raw_group as u32));

    // Build a minimal COFF object: one .rsrc section with ADDR32NB relocations
    // to its own section symbol (the addends are already in the data above).
    let mut obj = Vec::with_capacity(raw_size + 80 + relocs.len() * 10 + 64);
    let raw_ptr: u32 = 60; // 20-byte COFF header + one 40-byte section header
    let rel_ptr: u32 = raw_ptr + raw_size as u32;
    let sym_ptr: u32 = rel_ptr + relocs.len() as u32 * 10;
    obj.extend_from_slice(&0x8664u16.to_le_bytes()); // IMAGE_FILE_MACHINE_AMD64
    obj.extend_from_slice(&1u16.to_le_bytes());
    obj.extend_from_slice(&0u32.to_le_bytes());
    obj.extend_from_slice(&sym_ptr.to_le_bytes());
    obj.extend_from_slice(&2u32.to_le_bytes()); // section symbol + aux
    obj.extend_from_slice(&0u16.to_le_bytes());
    obj.extend_from_slice(&0u16.to_le_bytes());
    obj.extend_from_slice(b".rsrc\0\0\0");
    obj.extend_from_slice(&(raw_size as u32).to_le_bytes());
    obj.extend_from_slice(&0u32.to_le_bytes());
    obj.extend_from_slice(&(raw_size as u32).to_le_bytes());
    obj.extend_from_slice(&raw_ptr.to_le_bytes());
    obj.extend_from_slice(&rel_ptr.to_le_bytes());
    obj.extend_from_slice(&0u32.to_le_bytes());
    obj.extend_from_slice(&(relocs.len() as u16).to_le_bytes());
    obj.extend_from_slice(&0u16.to_le_bytes());
    obj.extend_from_slice(&0x4000_0040u32.to_le_bytes()); // initialized data, read
    assert_eq!(obj.len(), raw_ptr as usize);
    obj.extend_from_slice(&r);
    for (va, _target) in &relocs {
        obj.extend_from_slice(&va.to_le_bytes());
        obj.extend_from_slice(&0u32.to_le_bytes()); // symbol 0 = .rsrc section
        obj.extend_from_slice(&0x0003u16.to_le_bytes()); // IMAGE_REL_AMD64_ADDR32NB
    }
    // Section symbol (18 bytes) + one auxiliary section definition (18 bytes).
    obj.extend_from_slice(b".rsrc\0\0\0");
    obj.extend_from_slice(&0u32.to_le_bytes());
    obj.extend_from_slice(&1i16.to_le_bytes());
    obj.extend_from_slice(&0u16.to_le_bytes());
    obj.extend_from_slice(&3u8.to_le_bytes()); // IMAGE_SYM_CLASS_STATIC
    obj.extend_from_slice(&1u8.to_le_bytes());
    obj.extend_from_slice(&(raw_size as u32).to_le_bytes());
    obj.extend_from_slice(&(relocs.len() as u16).to_le_bytes());
    obj.extend_from_slice(&0u16.to_le_bytes());
    obj.extend_from_slice(&0u32.to_le_bytes());
    obj.extend_from_slice(&0u16.to_le_bytes());
    obj.extend_from_slice(&0u8.to_le_bytes()); // no selection
    obj.extend_from_slice(&[0u8; 3]);
    obj.extend_from_slice(&4u32.to_le_bytes()); // empty string table

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let obj_path = out_dir.join("stulink-icon-resource.o");
    let mut file = File::create(&obj_path).expect("create icon resource object");
    file.write_all(&obj).expect("write icon resource object");
    println!("cargo:rustc-link-arg-bins={}", obj_path.display());
}
