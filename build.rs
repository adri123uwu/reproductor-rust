//! Incrusta `assets/icon.ico` en el .exe sin necesitar windres ni rc.exe:
//! escribe a mano un objeto COFF con una sección `.rsrc`.
use std::{env, fs, path::Path};

const RT_ICON: u32 = 3;
const RT_GROUP_ICON: u32 = 14;
const LANG: u32 = 0x0409;

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    let var = |k| env::var(k).unwrap_or_default();
    if var("CARGO_CFG_TARGET_OS") != "windows" || var("CARGO_CFG_TARGET_ARCH") != "x86_64" {
        return;
    }
    let ico = fs::read("assets/icon.ico").expect("falta assets/icon.ico");
    let out = Path::new(&var("OUT_DIR")).join("icon.o");
    fs::write(&out, object(&ico)).unwrap();
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

fn object(ico: &[u8]) -> Vec<u8> {
    // Cada imagen del .ico es un recurso RT_ICON; el grupo las enumera.
    let n = u16le(ico, 4);
    let mut group = ico[..6].to_vec();
    let mut res = vec![]; // (tipo, id, datos)
    for i in 0..n as usize {
        let e = 6 + i * 16;
        let (len, off) = (u32le(ico, e + 8) as usize, u32le(ico, e + 12) as usize);
        group.extend(&ico[e..e + 12]);
        group.extend((i as u16 + 1).to_le_bytes());
        res.push((RT_ICON, i as u32 + 1, &ico[off..off + len]));
    }
    res.push((RT_GROUP_ICON, 1, &group));

    // Árbol de tres niveles: tipo -> id -> idioma -> datos.
    const DIR: usize = 16;
    const ENTRY: usize = 8;
    const SUB: u32 = 0x8000_0000;
    let ids = res.len();
    let root = DIR + 2 * ENTRY;
    let icons = DIR + (ids - 1) * ENTRY;
    let langs = root + icons + DIR + ENTRY;
    let entries = langs + ids * (DIR + ENTRY);
    let data = entries + ids * 16;

    let mut s: Vec<u8> = vec![];
    fn dir(s: &mut Vec<u8>, count: usize) {
        s.extend([0; 14]);
        s.extend((count as u16).to_le_bytes());
    }
    fn put(s: &mut Vec<u8>, v: &[u32]) {
        v.iter().for_each(|x| s.extend(x.to_le_bytes()));
    }
    dir(&mut s, 2);
    put(&mut s, &[RT_ICON, SUB | root as u32, RT_GROUP_ICON, SUB | (root + icons) as u32]);
    let lang_dir = |i: usize| SUB | (langs + i * (DIR + ENTRY)) as u32;
    dir(&mut s, ids - 1);
    for (i, r) in res[..ids - 1].iter().enumerate() {
        put(&mut s, &[r.1, lang_dir(i)]);
    }
    dir(&mut s, 1);
    put(&mut s, &[1, lang_dir(ids - 1)]);
    for i in 0..ids {
        dir(&mut s, 1);
        put(&mut s, &[LANG, (entries + i * 16) as u32]);
    }
    let mut off = data;
    for r in &res {
        put(&mut s, &[off as u32, r.2.len() as u32, 0, 0]);
        off += r.2.len().next_multiple_of(8);
    }
    for r in &res {
        s.extend(r.2);
        s.resize(s.len().next_multiple_of(8), 0);
    }

    // Cabecera COFF + una sección + reubicaciones + símbolo de la sección.
    let raw = 20 + 40;
    let relocs = raw + s.len();
    let symbols = relocs + ids * 10;
    let mut o: Vec<u8> = vec![];
    o.extend(0x8664u16.to_le_bytes());
    o.extend(1u16.to_le_bytes());
    put(&mut o, &[0, symbols as u32, 1, 0]);
    o.extend(b".rsrc\0\0\0");
    put(&mut o, &[0, 0, s.len() as u32, raw as u32, relocs as u32, 0]);
    o.extend((ids as u16).to_le_bytes());
    o.extend(0u16.to_le_bytes());
    put(&mut o, &[0x4030_0040]); // datos, lectura, alineación 4
    o.extend(&s);
    for i in 0..ids {
        put(&mut o, &[(entries + i * 16) as u32, 0]);
        o.extend(3u16.to_le_bytes()); // IMAGE_REL_AMD64_ADDR32NB
    }
    o.extend(b".rsrc\0\0\0");
    put(&mut o, &[0]);
    o.extend(1u16.to_le_bytes());
    o.extend(0u16.to_le_bytes());
    o.extend([3, 0]); // símbolo estático
    put(&mut o, &[4]); // tabla de cadenas vacía
    o
}
