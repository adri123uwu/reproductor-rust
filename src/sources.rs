//! De dónde sale la música: carpetas locales y YouTube (mediante yt-dlp).
use crate::playlist::{Src, Track};
use std::{
    os::windows::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
};

const EXTS: [&str; 8] = ["mp3", "m4a", "aac", "flac", "wav", "wma", "ogg", "opus"];
const NO_WINDOW: u32 = 0x0800_0000;

pub fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default()
}

pub fn scan(root: &Path) -> Vec<Track> {
    let mut out = vec![];
    let mut dirs = vec![root.to_path_buf()];
    while let Some(d) = dirs.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            // file_type no sigue enlaces: evita ciclos.
            let Ok(ft) = e.file_type() else { continue };
            let p = e.path();
            if ft.is_dir() {
                dirs.push(p);
            } else if p.extension().is_some_and(|x| EXTS.iter().any(|e| x.eq_ignore_ascii_case(e))) {
                let name = |s: Option<&std::ffi::OsStr>| s.map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let (size, modified, added) =
                    e.metadata().map_or((0, 0, 0), |m| (m.file_size(), m.last_write_time(), m.creation_time()));
                out.push(Track { title: name(p.file_stem()), sub: name(d.file_name()), secs: 0, size, modified, added, src: Src::File(p) });
            }
        }
    }
    out.shrink_to_fit();
    out
}

pub fn has_ytdlp() -> bool {
    exe_dir().join("yt-dlp.exe").exists()
        || std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("yt-dlp.exe").exists()))
}

/// Descarga yt-dlp de su GitHub oficial y comprueba el SHA-256 antes de usarlo.
pub fn install_ytdlp() -> Result<(), String> {
    const URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/";
    let sys = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into())).join("System32");
    let run = |exe: &str, args: &[&str]| {
        let out = Command::new(sys.join(exe)).args(args).stdin(Stdio::null()).creation_flags(NO_WINDOW).output();
        match out {
            Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
            _ => Err("No se pudo descargar yt-dlp".to_string()),
        }
    };
    let part = exe_dir().join("yt-dlp.part");
    let path = part.to_string_lossy();
    let r = (|| {
        let sums = run("curl.exe", &["-fsSL", "--proto", "=https", &format!("{URL}SHA2-256SUMS")])?;
        run("curl.exe", &["-fsSL", "--proto", "=https", "-o", &path, &format!("{URL}yt-dlp.exe")])?;
        let hash = run("certutil.exe", &["-hashfile", &path, "SHA256"])?;
        if !hash_matches(&sums, &hash) {
            return Err("La descarga de yt-dlp no pasó la verificación".into());
        }
        std::fs::rename(&part, exe_dir().join("yt-dlp.exe")).map_err(|e| e.to_string())
    })();
    let _ = std::fs::remove_file(&part);
    r
}

fn hash_matches(sums: &str, certutil: &str) -> bool {
    let want = sums.lines().find_map(|l| {
        let mut f = l.split_whitespace();
        let hash = f.next()?;
        (f.next()? == "yt-dlp.exe").then_some(hash)
    });
    want.is_some_and(|w| w.len() == 64 && certutil.lines().any(|l| l.trim().replace(' ', "").eq_ignore_ascii_case(w)))
}

fn ytdlp(args: &[&str]) -> Result<String, String> {
    let local = exe_dir().join("yt-dlp.exe");
    let exe = if local.exists() { local } else { "yt-dlp".into() };
    let out = Command::new(exe)
        .args(["--ignore-config", "--no-warnings", "--encoding", "utf-8", "--js-runtimes", "node", "--socket-timeout", "15"])
        .args(args)
        .stdin(Stdio::null())
        .creation_flags(NO_WINDOW)
        .output()
        .map_err(|_| "No encuentro yt-dlp.exe junto al programa".to_string())?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if text.trim().is_empty() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(err.lines().rev().find(|l| l.starts_with("ERROR")).unwrap_or("YouTube no devolvió resultados").to_string());
    }
    Ok(text)
}

pub fn search(q: &str) -> Result<Vec<Track>, String> {
    let target = if q.starts_with("https://") { q.to_string() } else { format!("ytsearch25:{q}") };
    let text = ytdlp(&[
        "--flat-playlist",
        "--playlist-end",
        "100",
        "--print",
        "%(id)s\t%(duration)s\t%(channel)s\t%(title)s",
        "--",
        &target,
    ])?;
    Ok(text.lines().filter_map(parse_line).collect())
}

fn parse_line(l: &str) -> Option<Track> {
    let mut f = l.splitn(4, '\t');
    let (id, dur, ch, title) = (f.next()?, f.next()?, f.next()?, f.next()?);
    // Un id de video tiene 11 caracteres; canales y listas no se pueden reproducir.
    if id.len() != 11 {
        return None;
    }
    Some(Track {
        title: title.trim().into(),
        sub: if ch == "NA" { String::new() } else { ch.into() },
        secs: dur.parse::<f64>().unwrap_or(0.0) as u32,
        size: 0,
        modified: 0,
        added: 0,
        src: Src::Yt(id.into()),
    })
}

const CACHE_FILES: usize = 10;

fn cache_dir() -> PathBuf {
    std::env::temp_dir().join("reproductor-rust")
}

fn cached(dir: &Path, id: &str) -> Option<PathBuf> {
    ["m4a", "mp4"].iter().map(|e| dir.join(format!("{id}.{e}"))).find(|p| p.exists())
}

/// Conserva solo las últimas canciones escuchadas; la que suena está bloqueada y no se borra.
fn prune(dir: &Path, keep: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut v: Vec<_> = rd.flatten().filter_map(|e| Some((e.metadata().ok()?.creation_time(), e.path()))).collect();
    v.sort();
    let n = v.len().saturating_sub(keep);
    for (_, p) in &v[..n] {
        let _ = std::fs::remove_file(p);
    }
}

/// Baja el audio a un archivo temporal: YouTube rechaza a menudo la reproducción directa.
/// `wanted` se consulta al llegar el turno, para no bajar canciones ya saltadas.
pub fn fetch(id: &str, wanted: impl Fn() -> bool) -> Result<PathBuf, String> {
    // Una descarga a la vez: menos RAM y sin choques entre precarga y reproducción.
    static ONE: Mutex<()> = Mutex::new(());
    let dir = cache_dir();
    if let Some(p) = cached(&dir, id) {
        return Ok(p);
    }
    let _turn = ONE.lock();
    if let Some(p) = cached(&dir, id) {
        return Ok(p);
    }
    if !wanted() {
        return Err(String::new());
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    prune(&dir, CACHE_FILES - 1);
    let url = format!("https://www.youtube.com/watch?v={id}");
    let out = dir.join("%(id)s.%(ext)s");
    let r = ytdlp(&[
        "--no-playlist", "-f", "ba[ext=m4a]/b[ext=mp4]", "--quiet",
        "-o", &out.to_string_lossy(), "--print", "after_move:filepath", "--", &url,
    ]);
    cached(&dir, id).ok_or_else(|| r.err().unwrap_or_else(|| "Audio no disponible".into()))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_download_hash() {
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        let sums = format!("{b}  yt-dlp\n{a}  yt-dlp.exe\n");
        assert!(hash_matches(&sums, &format!("SHA256 de x:\r\n{a}\r\nok")));
        assert!(!hash_matches(&sums, &format!("SHA256 de x:\r\n{b}\r\nok")));
        assert!(!hash_matches("", &a));
    }

    #[test]
    fn prune_keeps_newest() {
        let d = std::env::temp_dir().join(format!("reproductor-test-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for i in 0..4 {
            std::fs::write(d.join(format!("{i}.m4a")), "x").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        prune(&d, 2);
        assert!(cached(&d, "0").is_none() && cached(&d, "1").is_none());
        assert!(cached(&d, "2").is_some() && cached(&d, "3").is_some());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn parses_search_lines() {
        let t = parse_line("jNQXAC9IVRw\t19.0\tjawed\tMe at\tthe zoo").unwrap();
        assert_eq!((t.secs, t.sub.as_str(), t.title.as_str()), (19, "jawed", "Me at\tthe zoo"));
        assert_eq!(parse_line("jNQXAC9IVRw\tNA\tNA\tx").unwrap().secs, 0);
        assert!(parse_line("UCxxxxxxxxxxxxxxxxxxxxxx\tNA\tNA\tcanal").is_none());
        assert!(parse_line("basura").is_none());
    }
}
