//! Build step: embeds the application manifest and the app icon as resources.
//!
//! No resource compiler is needed: the .rsrc section is assembled here and
//! handed to the linker as a COFF object, which works with both the MSVC and
//! the GNU toolchains.

use std::fs;
use std::io::Write;
use std::path::PathBuf;

const APP_NAME: &str = "System Monitor Tray";
const ICON_FILE: &str = "assets/logo.ico";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICON_FILE}");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let machine: u16 = match std::env::var("TARGET").unwrap_or_default().split('-').next() {
        Some("i686") => 0x014c,
        Some("aarch64") => 0xaa64,
        _ => 0x8664,
    };

    let manifest = manifest_xml();
    let icons = fs::read(ICON_FILE).expect("assets/logo.ico is missing");

    // Resources: (type, id, data). RT_ICON = 3, RT_GROUP_ICON = 14, RT_MANIFEST = 24.
    let mut res: Vec<(u32, u32, Vec<u8>)> = Vec::new();
    let mut group = Vec::new();
    group.extend_from_slice(&0u16.to_le_bytes()); // reserved
    group.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    let images = parse_ico(&icons);
    group.extend_from_slice(&(images.len() as u16).to_le_bytes());
    for (i, img) in images.iter().enumerate() {
        let id = i as u16 + 1;
        res.push((3, id as u32, img.data.clone()));
        // GRPICONDIRENTRY: w, h, colors, reserved, planes, bitcount, bytes, id
        group.extend_from_slice(&[img.w, img.h, 0, 0]);
        group.extend_from_slice(&1u16.to_le_bytes());
        group.extend_from_slice(&img.bpp.to_le_bytes());
        group.extend_from_slice(&(img.data.len() as u32).to_le_bytes());
        group.extend_from_slice(&id.to_le_bytes());
    }
    res.push((14, 1, group));
    res.push((24, 1, manifest.into_bytes()));

    let obj = build_object(&res, machine);
    let path = out_dir.join("pulsetray-res.o");
    fs::File::create(&path).and_then(|mut f| f.write_all(&obj)).expect("cannot write resource object");
    println!("cargo:rustc-link-arg-bins={}", path.display());
}

fn manifest_xml() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="{APP_NAME}" version="1.0.0.0" processorArchitecture="*"/>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#
    )
}

struct IconImage {
    w: u8,
    h: u8,
    bpp: u16,
    data: Vec<u8>,
}

fn parse_ico(ico: &[u8]) -> Vec<IconImage> {
    let n = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    let mut out = Vec::new();
    for i in 0..n {
        let e = &ico[6 + i * 16..6 + i * 16 + 16];
        let size = u32::from_le_bytes([e[8], e[9], e[10], e[11]]) as usize;
        let off = u32::from_le_bytes([e[12], e[13], e[14], e[15]]) as usize;
        out.push(IconImage {
            w: e[0],
            h: e[1],
            bpp: u16::from_le_bytes([e[6], e[7]]),
            data: ico[off..off + size].to_vec(),
        });
    }
    out
}

/// Lays the resources out as a .rsrc section and wraps it in a COFF object.
fn build_object(res: &[(u32, u32, Vec<u8>)], machine: u16) -> Vec<u8> {
    let mut types: Vec<u32> = res.iter().map(|r| r.0).collect();
    types.sort_unstable();
    types.dedup();

    // Directory offsets, computed in the order the tree is written.
    let mut off = 16 + 8 * types.len() as u32;
    let mut type_dir = Vec::new();
    for t in &types {
        type_dir.push((*t, off));
        let n = res.iter().filter(|r| r.0 == *t).count() as u32;
        off += 16 + 8 * n;
    }
    let mut name_dir = Vec::new();
    for (t, _) in &type_dir {
        for (ty, id, _) in res.iter().filter(|r| r.0 == *t) {
            name_dir.push((*ty, *id, off));
            off += 16 + 8;
        }
    }
    let mut data_entry = Vec::new();
    for (ty, id, data) in res {
        data_entry.push((*ty, *id, off, data.len() as u32));
        off += 16;
    }
    // Data blobs, 8-byte aligned.
    let mut blobs = Vec::new();
    let mut data_off = off;
    for (ty, id, data) in res {
        blobs.push((*ty, *id, data_off, data.clone()));
        data_off += data.len() as u32;
        data_off = (data_off + 7) & !7;
    }

    let mut sec: Vec<u8> = Vec::new();
    let mut relocs: Vec<u32> = Vec::new();
    // Root directory.
    push_dir(&mut sec, types.len() as u16);
    for (t, d) in &type_dir {
        push_entry(&mut sec, *t, *d, true);
    }
    // Type directories.
    for (t, d) in &type_dir {
        let ids: Vec<u32> = res.iter().filter(|r| r.0 == *t).map(|r| r.1).collect();
        debug_assert_eq!(sec.len() as u32, *d);
        push_dir(&mut sec, ids.len() as u16);
        for id in ids {
            let nd = name_dir.iter().find(|(ty, i, _)| *ty == *t && *i == id).unwrap().2;
            push_entry(&mut sec, id, nd, true);
        }
    }
    // Name directories (one language entry each).
    for (ty, id, d) in &name_dir {
        debug_assert_eq!(sec.len() as u32, *d);
        push_dir(&mut sec, 1);
        let de = data_entry.iter().find(|(t, i, _, _)| t == ty && i == id).unwrap().2;
        push_entry(&mut sec, 0x0409, de, false);
    }
    // Data entries.
    for (ty, id, d, size) in &data_entry {
        debug_assert_eq!(sec.len() as u32, *d);
        let data_rva = blobs.iter().find(|(t, i, _, _)| t == ty && i == id).unwrap().2;
        relocs.push(sec.len() as u32);
        sec.extend_from_slice(&data_rva.to_le_bytes());
        sec.extend_from_slice(&size.to_le_bytes());
        sec.extend_from_slice(&0u32.to_le_bytes()); // code page
        sec.extend_from_slice(&0u32.to_le_bytes()); // reserved
    }
    // Data.
    for (_, _, d, data) in &blobs {
        debug_assert_eq!(sec.len() as u32, *d);
        sec.extend_from_slice(data);
        while sec.len() % 8 != 0 {
            sec.push(0);
        }
    }

    // COFF object: 20-byte header + 40-byte section header, then data,
    // relocations, and the section symbol + empty string table.
    let mut obj = vec![0u8; 60];
    obj.extend_from_slice(&sec);
    let reloc_ptr = obj.len() as u32;
    for r in &relocs {
        obj.extend_from_slice(&r.to_le_bytes());
        obj.extend_from_slice(&0u32.to_le_bytes()); // symbol 0 = the section
        obj.extend_from_slice(&3u16.to_le_bytes()); // IMAGE_REL_AMD64_ADDR32NB
    }
    let sym_ptr = obj.len() as u32;
    obj.extend_from_slice(b".rsrc\0\0\0");
    obj.extend_from_slice(&0u32.to_le_bytes());
    obj.extend_from_slice(&1u16.to_le_bytes());
    obj.extend_from_slice(&[0, 0, 3, 1]);
    obj.extend_from_slice(&(sec.len() as u32).to_le_bytes());
    obj.extend_from_slice(&(relocs.len() as u16).to_le_bytes());
    obj.extend_from_slice(&[0u8; 12]);
    obj.extend_from_slice(&[0u8; 4]); // empty string table

    let mut hdr: Vec<u8> = Vec::new();
    hdr.extend_from_slice(&machine.to_le_bytes());
    hdr.extend_from_slice(&1u16.to_le_bytes()); // one section
    hdr.extend_from_slice(&0u32.to_le_bytes()); // timestamp
    hdr.extend_from_slice(&sym_ptr.to_le_bytes());
    hdr.extend_from_slice(&2u32.to_le_bytes()); // symbols: section + aux
    hdr.extend_from_slice(&0u16.to_le_bytes()); // optional header size
    hdr.extend_from_slice(&0u16.to_le_bytes()); // characteristics
    hdr.extend_from_slice(b".rsrc\0\0\0");
    hdr.extend_from_slice(&[0u8; 8]); // virtual size, virtual address
    hdr.extend_from_slice(&(sec.len() as u32).to_le_bytes());
    hdr.extend_from_slice(&60u32.to_le_bytes()); // pointer to raw data
    hdr.extend_from_slice(&reloc_ptr.to_le_bytes());
    hdr.extend_from_slice(&0u32.to_le_bytes()); // pointer to line numbers
    hdr.extend_from_slice(&(relocs.len() as u16).to_le_bytes());
    hdr.extend_from_slice(&0u16.to_le_bytes()); // number of line numbers
    hdr.extend_from_slice(&[0x40, 0, 0x30, 0xc0]); // initialised data | read
    obj[..60].copy_from_slice(&hdr);
    obj
}

fn push_dir(sec: &mut Vec<u8>, id_entries: u16) {
    let mut t = [0u8; 16];
    t[14..16].copy_from_slice(&id_entries.to_le_bytes());
    sec.extend_from_slice(&t);
}

fn push_entry(sec: &mut Vec<u8>, id: u32, offset: u32, subdir: bool) {
    sec.extend_from_slice(&id.to_le_bytes());
    let flag = if subdir { 0x8000_0000 } else { 0 };
    sec.extend_from_slice(&((offset & 0x7fff_ffff) | flag).to_le_bytes());
}
