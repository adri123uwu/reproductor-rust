#![windows_subsystem = "windows"]
mod playlist;
mod sources;

use playlist::{Key, Playlist, Repeat, Src, Track};
use std::{
    cell::{Cell, OnceCell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering::SeqCst},
    thread,
    time::Duration,
};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        Media::MediaFoundation::*,
        System::{
            ApplicationInstallationAndServicing::*, Com::*, LibraryLoader::*, SystemInformation::*, Time::*,
        },
        UI::{Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
};

const fn rgb(r: u32, g: u32, b: u32) -> COLORREF {
    COLORREF(r | g << 8 | b << 16)
}
const BG: COLORREF = rgb(24, 24, 27);
const BAR: COLORREF = rgb(34, 34, 39);
const LINE: COLORREF = rgb(70, 70, 78);
const TEXT: COLORREF = rgb(236, 236, 240);
const DIM: COLORREF = rgb(160, 160, 170);
const ACCENT: COLORREF = rgb(255, 138, 76);

const M_SCAN: u32 = WM_APP + 1;
const M_SEARCH: u32 = WM_APP + 2;
const M_RESOLVED: u32 = WM_APP + 3;
const M_ENDED: u32 = WM_APP + 4;
const M_ERROR: u32 = WM_APP + 5;
const M_READY: u32 = WM_APP + 6;

const TOP: i32 = 56;
const BOTTOM: i32 = 112;

const LIB: u8 = 0;
const YT: u8 = 1;
const QUEUE: u8 = 2;

// Cada tarea nueva invalida los resultados atrasados de la anterior.
static PLAY_GEN: AtomicU32 = AtomicU32::new(0);
static SCAN_GEN: AtomicU32 = AtomicU32::new(0);
static SEARCH_GEN: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    None,
    Tab(u8),
    Folder,
    Sort,
    Shuffle,
    Prev,
    Play,
    Next,
    Repeat,
    Seek,
    Volume,
}

struct App {
    wnd: HWND,
    list: HWND,
    edit: HWND,
    font: HFONT,
    bold: HFONT,
    icons: HFONT,
    big: HFONT,
    edit_brush: HBRUSH,
    dpi: i32,
    media: IMFPMediaPlayer,
    view: Cell<u8>,
    lib: RefCell<Vec<Rc<Track>>>,
    yt: RefCell<Vec<Rc<Track>>>,
    shown: RefCell<Vec<Rc<Track>>>,
    pl: RefCell<Playlist>,
    folder: RefCell<PathBuf>,
    status: RefCell<String>,
    query: RefCell<String>,
    /// Criterio y sentido (true = descendente) para mi música y para YouTube.
    sorts: [Cell<(Key, bool)>; 2],
    volume: Cell<f32>,
    loading: Cell<bool>,
    loaded: Cell<bool>,
    playing: Cell<bool>,
    fails: Cell<u32>,
    drag: Cell<Hit>,
    drag_pos: Cell<f32>,
}

thread_local!(static APP: OnceCell<&'static App> = const { OnceCell::new() });
fn app() -> Option<&'static App> {
    APP.with(|a| a.get().copied())
}

fn post<T>(wnd: isize, msg: u32, gen: u32, data: T) {
    let p = Box::into_raw(Box::new(data));
    unsafe {
        if PostMessageW(HWND(wnd as _), msg, WPARAM(gen as usize), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
    }
}

#[implement(IMFPMediaPlayerCallback)]
struct Events(isize);
impl IMFPMediaPlayerCallback_Impl for Events_Impl {
    fn OnMediaPlayerEvent(&self, h: *const MFP_EVENT_HEADER) {
        unsafe {
            let h = &*h;
            let send = |m, gen: usize, l: isize| {
                let _ = PostMessageW(HWND(self.0 as _), m, WPARAM(gen), LPARAM(l));
            };
            let gen = PLAY_GEN.load(SeqCst) as usize;
            if h.eEventType == MFP_EVENT_TYPE_MEDIAITEM_CREATED {
                let e = &*(h as *const _ as *const MFP_MEDIAITEM_CREATED_EVENT);
                if e.dwUserData != gen {
                    return;
                }
                if h.hrEvent.is_err() {
                    send(M_ERROR, gen, h.hrEvent.0 as isize);
                } else if let (Some(p), Some(item)) = (h.pMediaPlayer.as_ref(), e.pMediaItem.as_ref()) {
                    if let Err(e) = p.SetMediaItem(item) {
                        send(M_ERROR, gen, e.code().0 as isize);
                    }
                }
            } else if h.hrEvent.is_err() {
                send(M_ERROR, gen, h.hrEvent.0 as isize);
            } else if h.eEventType == MFP_EVENT_TYPE_MEDIAITEM_SET {
                send(M_READY, gen, 0);
            } else if h.eEventType == MFP_EVENT_TYPE_PLAYBACK_ENDED {
                send(M_ENDED, gen, 0);
            }
        }
    }
}

fn mmss(s: u32) -> String {
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

impl App {
    fn px(&self, v: i32) -> i32 {
        v * self.dpi / 96
    }
    fn size(&self) -> (i32, i32) {
        let mut r = RECT::default();
        unsafe { let _ = GetClientRect(self.wnd, &mut r); }
        (r.right, r.bottom)
    }
    fn refresh(&self) {
        unsafe { let _ = InvalidateRect(self.wnd, None, false); }
    }
    fn say(&self, s: impl Into<String>) {
        *self.status.borrow_mut() = s.into();
        self.refresh();
    }

    // ---------- reproducción ----------
    fn time(&self) -> (f32, f32) {
        if !self.loaded.get() {
            return (0.0, 0.0);
        }
        let f = |v: Result<PROPVARIANT>| v.ok().and_then(|v| i64::try_from(&v).ok()).unwrap_or(0) as f32 / 1e7;
        unsafe { (f(self.media.GetPosition(&GUID::zeroed())), f(self.media.GetDuration(&GUID::zeroed()))) }
    }

    fn start(&self, t: Option<Rc<Track>>) {
        let Some(t) = t else {
            self.playing.set(false);
            unsafe { let _ = self.media.Stop(); }
            self.say("Fin de la lista");
            return;
        };
        let gen = PLAY_GEN.fetch_add(1, SeqCst) + 1;
        unsafe { let _ = self.media.Stop(); }
        self.loaded.set(false);
        self.loading.set(true);
        self.playing.set(true);
        self.say("Cargando…");
        unsafe {
            let _ = SetWindowTextW(self.wnd, &HSTRING::from(format!("{} — Reproductor", t.title)));
        }
        match &t.src {
            Src::File(p) => self.open(&p.to_string_lossy(), gen),
            Src::Yt(id) => {
                let (id, w) = (id.clone(), self.wnd.0 as isize);
                thread::spawn(move || {
                    // Al pulsar "siguiente" varias veces solo se carga la última.
                    thread::sleep(Duration::from_millis(300));
                    if PLAY_GEN.load(SeqCst) == gen {
                        post(w, M_RESOLVED, gen, sources::fetch(&id, || PLAY_GEN.load(SeqCst) == gen));
                    }
                });
            }
        }
        if self.view.get() == QUEUE {
            self.fill();
        } else {
            unsafe { let _ = InvalidateRect(self.list, None, false); }
        }
    }

    /// Deja lista la siguiente canción de YouTube para que no haya espera.
    fn preload(&self, gen: u32) {
        let pl = self.pl.borrow();
        if pl.repeat == Repeat::One {
            return;
        }
        if let Some(Src::Yt(id)) = pl.upcoming().first().map(|t| &t.src) {
            let id = id.clone();
            thread::spawn(move || sources::fetch(&id, || PLAY_GEN.load(SeqCst) == gen));
        }
    }

    fn open(&self, url: &str, gen: u32) {
        if let Err(e) = unsafe { self.media.CreateMediaItemFromURL(&HSTRING::from(url), false, gen as usize, None) } {
            self.failed(&e.message());
        }
    }

    fn failed(&self, why: &str) {
        self.loading.set(false);
        self.loaded.set(false);
        let n = self.fails.get() + 1;
        self.fails.set(n);
        // Salta una canción dañada, pero no recorre toda la lista si no hay internet.
        if n < 3 {
            let t = self.pl.borrow_mut().next(false);
            if t.is_some() {
                self.start(t);
                return self.say(format!("Omitida: {why}"));
            }
        }
        self.playing.set(false);
        self.say(format!("No se pudo reproducir: {why}"));
    }

    fn next(&self, auto: bool) {
        let t = self.pl.borrow_mut().next(auto);
        if t.is_some() || auto {
            self.start(t);
        }
    }
    fn prev(&self) {
        if self.time().0 > 3.0 {
            return self.seek(0.0);
        }
        let t = self.pl.borrow_mut().prev();
        if t.is_some() {
            self.start(t);
        }
    }
    fn toggle(&self) {
        if self.loading.get() {
            // Se respeta al terminar de cargar.
            self.playing.set(!self.playing.get());
        } else if self.loaded.get() {
            let p = !self.playing.get();
            self.playing.set(p);
            unsafe { let _ = if p { self.media.Play() } else { self.media.Pause() }; }
        } else {
            let cur = self.pl.borrow().current.clone();
            if cur.is_some() {
                self.fails.set(0);
                self.start(cur);
            } else {
                self.play_row(self.selected().unwrap_or(0));
            }
        }
        self.refresh();
    }
    fn seek(&self, secs: f32) {
        if self.loaded.get() {
            let v = PROPVARIANT::from((secs.max(0.0) as f64 * 1e7) as i64);
            unsafe { let _ = self.media.SetPosition(&GUID::zeroed(), &v); }
            self.refresh();
        }
    }
    fn set_volume(&self, v: f32) {
        self.volume.set(v.clamp(0.0, 1.0));
        // Curva cuadrática: el oído percibe el volumen de forma no lineal.
        unsafe { let _ = self.media.SetVolume(self.volume.get().powi(2)); }
        self.refresh();
    }
    fn play_row(&self, i: usize) {
        self.fails.set(0);
        let t = if self.view.get() == QUEUE {
            self.pl.borrow_mut().jump(i)
        } else {
            let list = self.shown.borrow().clone();
            if i >= list.len() {
                return;
            }
            let mut pl = self.pl.borrow_mut();
            pl.play_from(list, i);
            pl.current.clone()
        };
        if t.is_some() {
            self.start(t);
        }
    }

    // ---------- listas ----------
    fn selected(&self) -> Option<usize> {
        let r = unsafe { SendMessageW(self.list, LVM_GETNEXTITEM, WPARAM(usize::MAX), LPARAM(LVNI_SELECTED as isize)) };
        usize::try_from(r.0).ok()
    }
    fn edit_text(&self) -> String {
        let mut b = [0u16; 1024];
        let n = unsafe { GetWindowTextW(self.edit, &mut b) };
        String::from_utf16_lossy(&b[..n as usize]).trim().to_string()
    }
    fn fill(&self) {
        let mut v: Vec<Rc<Track>> = match self.view.get() {
            LIB => {
                let q = self.edit_text().to_lowercase();
                self.lib.borrow().iter()
                    .filter(|t| q.is_empty() || t.title.to_lowercase().contains(&q) || t.sub.to_lowercase().contains(&q))
                    .cloned().collect()
            }
            YT => self.yt.borrow().clone(),
            _ => self.pl.borrow().upcoming(),
        };
        if let Some(s) = self.sorts.get(self.view.get() as usize) {
            let (key, desc) = s.get();
            playlist::sort(&mut v, key, desc);
        }
        let n = v.len();
        *self.shown.borrow_mut() = v;
        unsafe {
            SendMessageW(self.list, LVM_SETITEMCOUNT, WPARAM(n), LPARAM(0));
            let _ = InvalidateRect(self.list, None, true);
        }
    }
    /// Tercera columna: el dato por el que se está ordenando.
    fn detail(&self, t: &Track) -> String {
        if let Src::Yt(_) = t.src {
            return if t.secs > 0 { mmss(t.secs) } else { String::new() };
        }
        let date = match self.sorts[0].get().0 {
            Key::Modified => t.modified,
            Key::Added => t.added,
            Key::Kind => {
                let Src::File(p) = &t.src else { return String::new() };
                return p.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default();
            }
            _ => return format!("{:.1} MB", t.size as f64 / 1048576.0),
        };
        let ft = FILETIME { dwLowDateTime: date as u32, dwHighDateTime: (date >> 32) as u32 };
        let (mut utc, mut st) = (SYSTEMTIME::default(), SYSTEMTIME::default());
        unsafe {
            if FileTimeToSystemTime(&ft, &mut utc).is_err() || SystemTimeToTzSpecificLocalTime(None, &utc, &mut st).is_err() {
                return String::new();
            }
        }
        format!("{:02}/{:02}/{}", st.wDay, st.wMonth, st.wYear)
    }
    fn set_view(&self, v: u8) {
        let old = self.view.replace(v);
        if old != v {
            // Cada vista conserva su propio texto: filtro local o búsqueda de YouTube.
            unsafe {
                if v == QUEUE || old == QUEUE {
                    let _ = ShowWindow(self.edit, if v == QUEUE { SW_HIDE } else { SW_SHOW });
                }
                let cue = if v == YT { w!("Buscar en YouTube o pegar enlace, y Enter") } else { w!("Filtrar mi música") };
                SendMessageW(self.edit, EM_SETCUEBANNER, WPARAM(1), LPARAM(cue.0 as isize));
                if v != QUEUE {
                    let text = if v == YT { self.query.borrow().clone() } else { String::new() };
                    let _ = SetWindowTextW(self.edit, &HSTRING::from(text));
                    if v == YT {
                        let _ = SetFocus(self.edit);
                    }
                }
            }
        }
        self.fill();
        self.refresh();
    }
    fn scan(&self) {
        let gen = SCAN_GEN.fetch_add(1, SeqCst) + 1;
        let (dir, w) = (self.folder.borrow().clone(), self.wnd.0 as isize);
        self.say("Leyendo la carpeta…");
        thread::spawn(move || post(w, M_SCAN, gen, sources::scan(&dir)));
    }
    fn search(&self) {
        let q = self.edit_text();
        if q.is_empty() {
            return;
        }
        let install = !sources::has_ytdlp();
        if install {
            let msg = w!("Para usar YouTube hace falta yt-dlp, un programa libre aparte (unos 23 MB).\n\n¿Descargarlo de su GitHub oficial?");
            if unsafe { MessageBoxW(self.wnd, msg, w!("Reproductor"), MB_YESNO | MB_ICONQUESTION) } != IDYES {
                return;
            }
        }
        *self.query.borrow_mut() = q.clone();
        let gen = SEARCH_GEN.fetch_add(1, SeqCst) + 1;
        let w = self.wnd.0 as isize;
        self.say(if install { "Descargando yt-dlp…" } else { "Buscando en YouTube…" });
        thread::spawn(move || {
            let r = if install { sources::install_ytdlp() } else { Ok(()) };
            post(w, M_SEARCH, gen, r.and_then(|_| sources::search(&q)));
        });
    }
    fn pick_folder(&self) {
        unsafe {
            let r = (|| -> Result<String> {
                let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
                d.SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
                d.Show(self.wnd)?;
                let p = d.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
                let s = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as _));
                Ok(s)
            })();
            if let Ok(s) = r {
                *self.folder.borrow_mut() = s.into();
                self.save();
                self.set_view(LIB);
                self.scan();
            }
        }
    }
    fn menu(&self) {
        let Some(i) = self.selected() else { return };
        let Some(t) = self.shown.borrow().get(i).cloned() else { return };
        let in_queue = self.view.get() == QUEUE;
        unsafe {
            let Ok(m) = CreatePopupMenu() else { return };
            let _ = AppendMenuW(m, MF_STRING, 1, w!("Reproducir"));
            if !in_queue {
                let _ = AppendMenuW(m, MF_STRING, 2, w!("Reproducir a continuación"));
                let _ = AppendMenuW(m, MF_STRING, 3, w!("Agregar a la cola"));
            } else if i < self.pl.borrow().queue.len() {
                let _ = AppendMenuW(m, MF_STRING, 4, w!("Quitar de la cola"));
            }
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let c = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, self.wnd, None);
            let _ = DestroyMenu(m);
            match c.0 {
                1 => self.play_row(i),
                2 => self.pl.borrow_mut().queue.push_front(t),
                3 => self.pl.borrow_mut().queue.push_back(t),
                4 => {
                    let mut pl = self.pl.borrow_mut();
                    // La lista pudo avanzar con el menú abierto.
                    if let Some(k) = pl.queue.iter().position(|q| Rc::ptr_eq(q, &t)) {
                        pl.queue.remove(k);
                    }
                }
                _ => return,
            }
            if c.0 == 2 || c.0 == 3 {
                self.say("Agregada a la cola");
            }
            if in_queue {
                self.fill();
            }
        }
    }

    fn sort_menu(&self) {
        let v = self.view.get();
        let Some(cell) = self.sorts.get(v as usize) else { return };
        let (key, desc) = cell.get();
        let items: &[(Key, &str)] = if v == LIB {
            &[
                (Key::Name, "Nombre"),
                (Key::Modified, "Fecha de modificación"),
                (Key::Added, "Fecha en que se agregó"),
                (Key::Size, "Tamaño"),
                (Key::Kind, "Tipo de archivo"),
                (Key::Sub, "Carpeta"),
            ]
        } else {
            &[(Key::Original, "Relevancia"), (Key::Name, "Nombre"), (Key::Sub, "Canal"), (Key::Duration, "Duración")]
        };
        unsafe {
            let Ok(m) = CreatePopupMenu() else { return };
            for (i, (k, s)) in items.iter().enumerate() {
                let _ = AppendMenuW(m, MF_STRING, i + 1, &HSTRING::from(*s));
                if *k == key {
                    let _ = CheckMenuRadioItem(m, 1, items.len() as u32, i as u32 + 1, MF_BYCOMMAND.0);
                }
            }
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(m, MF_STRING, 101, w!("Ascendente"));
            let _ = AppendMenuW(m, MF_STRING, 102, w!("Descendente"));
            let _ = CheckMenuRadioItem(m, 101, 102, 101 + desc as u32, MF_BYCOMMAND.0);
            let r = self.hits().into_iter().find(|h| h.0 == Hit::Sort).map(|h| h.1).unwrap_or_default();
            let mut p = POINT { x: r.right, y: r.bottom };
            let _ = ClientToScreen(self.wnd, &mut p);
            let c = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTALIGN, p.x, p.y, 0, self.wnd, None).0;
            let _ = DestroyMenu(m);
            cell.set(match c {
                101 => (key, false),
                102 => (key, true),
                // Al elegir fecha o tamaño, lo más útil es ver primero lo más nuevo o grande.
                c if c >= 1 && c as usize <= items.len() => {
                    let k = items[c as usize - 1].0;
                    if k == key { (k, desc) } else { (k, matches!(k, Key::Modified | Key::Added | Key::Size)) }
                }
                _ => return,
            });
        }
        self.fill();
        self.save();
    }

    // ---------- configuración ----------
    fn save(&self) {
        let pl = self.pl.borrow();
        let ord = |i: usize| {
            let (k, d) = self.sorts[i].get();
            format!("{},{}", k as u8, d as u8)
        };
        let s = format!(
            "carpeta={}\nvolumen={}\naleatorio={}\nrepetir={}\norden={}\norden_youtube={}\n",
            self.folder.borrow().display(), self.volume.get(), pl.shuffle as u8, pl.repeat as u8, ord(0), ord(1)
        );
        let _ = std::fs::write(sources::exe_dir().join("config.txt"), s);
    }
    fn load(&self) {
        let s = std::fs::read_to_string(sources::exe_dir().join("config.txt")).unwrap_or_default();
        let mut pl = self.pl.borrow_mut();
        for (k, v) in s.lines().filter_map(|l| l.split_once('=')) {
            let yt = k == "orden_youtube";
            match k {
                "carpeta" => *self.folder.borrow_mut() = v.into(),
                "volumen" => self.volume.set(v.parse().unwrap_or(0.8)),
                "orden" | "orden_youtube" => {
                    if let Some((k, d)) = v.split_once(',') {
                        if let Some(&k) = k.parse().ok().and_then(|i: usize| Key::ALL.get(i)) {
                            self.sorts[yt as usize].set((k, d == "1"));
                        }
                    }
                }
                "aleatorio" => pl.shuffle = v == "1",
                "repetir" => pl.repeat = match v { "1" => Repeat::All, "2" => Repeat::One, _ => Repeat::Off },
                _ => {}
            }
        }
    }

    // ---------- dibujo ----------
    fn hits(&self) -> Vec<(Hit, RECT)> {
        let (w, h) = self.size();
        let r = |x, y, cw, ch| RECT { left: x, top: y, right: x + cw, bottom: y + ch };
        let p = |v| self.px(v);
        let y = h - p(BOTTOM);
        let by = y + p(62);
        let c = w / 2;
        vec![
            (Hit::Tab(LIB), r(p(12), p(10), p(92), p(36))),
            (Hit::Tab(YT), r(p(106), p(10), p(82), p(36))),
            (Hit::Tab(QUEUE), r(p(190), p(10), p(62), p(36))),
            (Hit::Folder, r(w - p(48), p(10), p(36), p(36))),
            (Hit::Sort, r(w - p(90), p(10), p(36), p(36))),
            (Hit::Shuffle, r(c - p(114), by, p(40), p(40))),
            (Hit::Prev, r(c - p(67), by, p(40), p(40))),
            (Hit::Play, r(c - p(20), by, p(40), p(40))),
            (Hit::Next, r(c + p(27), by, p(40), p(40))),
            (Hit::Repeat, r(c + p(74), by, p(40), p(40))),
            (Hit::Seek, r(p(64), y + p(38), w - p(128), p(20))),
            (Hit::Volume, r(w - p(116), by + p(10), p(100), p(20))),
        ]
    }
    fn hit(&self, x: i32, y: i32) -> Hit {
        self.hits().into_iter().find(|(_, r)| x >= r.left && x < r.right && y >= r.top && y < r.bottom).map_or(Hit::None, |h| h.0)
    }
    fn fraction(&self, h: Hit, x: i32) -> f32 {
        let r = self.hits().into_iter().find(|k| k.0 == h).map(|k| k.1).unwrap_or_default();
        ((x - r.left) as f32 / (r.right - r.left).max(1) as f32).clamp(0.0, 1.0)
    }

    unsafe fn text(&self, dc: HDC, s: &str, mut r: RECT, font: HFONT, color: COLORREF, fmt: DRAW_TEXT_FORMAT) {
        SelectObject(dc, font);
        SetTextColor(dc, color);
        let mut s: Vec<u16> = s.encode_utf16().collect();
        if !s.is_empty() {
            DrawTextW(dc, &mut s, &mut r, fmt | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
        }
    }
    unsafe fn rect(&self, dc: HDC, r: RECT, c: COLORREF) {
        SetDCBrushColor(dc, c);
        FillRect(dc, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
    }
    unsafe fn slider(&self, dc: HDC, r: RECT, f: f32) {
        let (m, t) = ((r.top + r.bottom) / 2, self.px(2));
        let x = r.left + ((r.right - r.left) as f32 * f.clamp(0.0, 1.0)) as i32;
        self.rect(dc, RECT { top: m - t, bottom: m + t, ..r }, LINE);
        self.rect(dc, RECT { top: m - t, bottom: m + t, right: x, ..r }, ACCENT);
        let k = self.px(6);
        SelectObject(dc, GetStockObject(DC_BRUSH));
        SelectObject(dc, GetStockObject(NULL_PEN));
        SetDCBrushColor(dc, ACCENT);
        let _ = Ellipse(dc, x - k, m - k, x + k + 1, m + k + 1);
    }

    unsafe fn paint(&self) {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(self.wnd, &mut ps);
        let (w, h) = self.size();
        for (y, sh) in [(0, self.px(TOP)), (h - self.px(BOTTOM), self.px(BOTTOM))] {
            if w <= 0 || ps.rcPaint.bottom <= y || ps.rcPaint.top >= y + sh {
                continue;
            }
            let mem = CreateCompatibleDC(dc);
            let bmp = CreateCompatibleBitmap(dc, w, sh);
            let old = SelectObject(mem, bmp);
            let _ = SetViewportOrgEx(mem, 0, -y, None);
            SetBkMode(mem, TRANSPARENT);
            self.rect(mem, RECT { left: 0, top: y, right: w, bottom: y + sh }, BAR);
            if y == 0 { self.paint_top(mem) } else { self.paint_bottom(mem, w, y) }
            let _ = SetViewportOrgEx(mem, 0, 0, None);
            let _ = BitBlt(dc, 0, y, w, sh, mem, 0, 0, SRCCOPY);
            SelectObject(mem, old);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(mem);
        }
        let _ = EndPaint(self.wnd, &ps);
    }
    unsafe fn paint_top(&self, dc: HDC) {
        for (h, r) in self.hits() {
            match h {
                Hit::Tab(v) => {
                    let on = self.view.get() == v;
                    let s = ["Mi música", "YouTube", "Cola"][v as usize];
                    self.text(dc, s, r, self.bold, if on { TEXT } else { DIM }, DT_CENTER);
                    if on {
                        self.rect(dc, RECT { left: r.left + self.px(12), right: r.right - self.px(12), top: r.bottom - self.px(3), bottom: r.bottom }, ACCENT);
                    }
                }
                Hit::Sort if self.view.get() != QUEUE => self.text(dc, "\u{E8CB}", r, self.icons, TEXT, DT_CENTER),
                Hit::Folder => self.text(dc, "\u{E8B7}", r, self.icons, TEXT, DT_CENTER),
                _ => {}
            }
        }
    }
    unsafe fn paint_bottom(&self, dc: HDC, w: i32, y: i32) {
        let p = |v| self.px(v);
        let pl = self.pl.borrow();
        let (mut pos, dur) = self.time();
        if self.drag.get() == Hit::Seek {
            pos = self.drag_pos.get() * dur;
        }
        let title = pl.current.as_ref().map_or("Nada en reproducción", |t| t.title.as_str());
        self.text(dc, title, RECT { left: p(16), top: y + p(8), right: w - p(16), bottom: y + p(36) }, self.bold, TEXT, DT_LEFT | DT_END_ELLIPSIS);
        let yt = (y + p(38), y + p(58));
        self.text(dc, &mmss(pos as u32), RECT { left: p(8), top: yt.0, right: p(56), bottom: yt.1 }, self.font, DIM, DT_RIGHT);
        self.text(dc, &mmss(dur as u32), RECT { left: w - p(56), top: yt.0, right: w - p(4), bottom: yt.1 }, self.font, DIM, DT_LEFT);
        self.text(dc, &self.status.borrow(), RECT { left: p(16), top: y + p(64), right: w / 2 - p(122), bottom: y + p(100) }, self.font, DIM, DT_LEFT | DT_END_ELLIPSIS);
        for (h, r) in self.hits() {
            let icon = |s: &str, f, c| self.text(dc, s, r, f, c, DT_CENTER);
            match h {
                Hit::Shuffle => icon("\u{E8B1}", self.icons, if pl.shuffle { ACCENT } else { DIM }),
                Hit::Prev => icon("\u{E892}", self.icons, TEXT),
                Hit::Play => icon(if self.playing.get() { "\u{E769}" } else { "\u{E768}" }, self.big, TEXT),
                Hit::Next => icon("\u{E893}", self.icons, TEXT),
                Hit::Repeat => match pl.repeat {
                    Repeat::Off => icon("\u{E8EE}", self.icons, DIM),
                    Repeat::All => icon("\u{E8EE}", self.icons, ACCENT),
                    Repeat::One => icon("\u{E8ED}", self.icons, ACCENT),
                },
                Hit::Seek => self.slider(dc, r, if dur > 0.0 { pos / dur } else { 0.0 }),
                Hit::Volume => {
                    self.slider(dc, r, self.volume.get());
                    let ir = RECT { left: r.left - p(34), right: r.left - p(8), ..r };
                    self.text(dc, "\u{E767}", ir, self.icons, DIM, DT_CENTER);
                }
                _ => {}
            }
        }
    }

    // ---------- entrada ----------
    fn click(&self, h: Hit, x: i32) {
        match h {
            Hit::Tab(v) => self.set_view(v),
            Hit::Folder => self.pick_folder(),
            Hit::Sort => self.sort_menu(),
            Hit::Prev => { self.fails.set(0); self.prev() }
            Hit::Play => self.toggle(),
            Hit::Next => { self.fails.set(0); self.next(false) }
            Hit::Shuffle => {
                let mut pl = self.pl.borrow_mut();
                let on = !pl.shuffle;
                pl.set_shuffle(on);
                drop(pl);
                if self.view.get() == QUEUE {
                    self.fill();
                }
                self.say(if on { "Aleatorio activado" } else { "Aleatorio desactivado" });
                self.save();
            }
            Hit::Repeat => {
                let mut pl = self.pl.borrow_mut();
                let (r, s) = match pl.repeat {
                    Repeat::Off => (Repeat::All, "Repetir todas"),
                    Repeat::All => (Repeat::One, "Repetir una"),
                    Repeat::One => (Repeat::Off, "Sin repetir"),
                };
                pl.repeat = r;
                drop(pl);
                self.say(s);
                self.save();
            }
            Hit::Seek | Hit::Volume => {
                self.drag.set(h);
                unsafe { SetCapture(self.wnd); }
                self.dragging(x);
            }
            Hit::None => unsafe { let _ = SetFocus(self.list); },
        }
    }
    fn dragging(&self, x: i32) {
        match self.drag.get() {
            Hit::Seek => {
                self.drag_pos.set(self.fraction(Hit::Seek, x));
                self.refresh();
            }
            Hit::Volume => self.set_volume(self.fraction(Hit::Volume, x)),
            _ => {}
        }
    }

    /// Atajos globales de la ventana. Devuelve true si se consumió la tecla.
    fn key(&self, vk: u16, in_edit: bool) -> bool {
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        match VIRTUAL_KEY(vk) {
            VK_RETURN if in_edit => {
                if self.view.get() == YT { self.search() } else { self.play_row(0) }
            }
            VK_TAB => unsafe { let _ = SetFocus(if in_edit { self.list } else { self.edit }); },
            VK_F if ctrl => unsafe { let _ = SetFocus(self.edit); },
            VK_1 if ctrl => self.set_view(LIB),
            VK_2 if ctrl => self.set_view(YT),
            VK_3 if ctrl => self.set_view(QUEUE),
            _ if in_edit => return false,
            VK_RETURN => {
                if let Some(i) = self.selected() {
                    self.play_row(i);
                }
            }
            VK_SPACE => self.toggle(),
            VK_RIGHT if ctrl => self.click(Hit::Next, 0),
            VK_LEFT if ctrl => self.click(Hit::Prev, 0),
            VK_RIGHT => self.seek(self.time().0 + 5.0),
            VK_LEFT => self.seek(self.time().0 - 5.0),
            VK_O => self.sort_menu(),
            VK_S => self.click(Hit::Shuffle, 0),
            VK_R => self.click(Hit::Repeat, 0),
            _ => return false,
        }
        true
    }

    unsafe fn layout(&self) {
        let (w, h) = self.size();
        let p = |v| self.px(v);
        let _ = MoveWindow(self.edit, p(266), p(17), (w - p(266 + 102)).max(0), p(24), true);
        let lh = (h - p(TOP + BOTTOM)).max(0);
        let _ = MoveWindow(self.list, 0, p(TOP), w, lh, true);
        let usable = w - GetSystemMetrics(SM_CXVSCROLL) - p(4);
        for (i, cw) in [usable - p(290), p(200), p(90)].into_iter().enumerate() {
            SendMessageW(self.list, LVM_SETCOLUMNWIDTH, WPARAM(i), LPARAM(cw.max(40) as isize));
        }
        self.refresh();
    }

    unsafe fn notify(&self, l: LPARAM) -> LRESULT {
        let h = &*(l.0 as *const NMHDR);
        if h.hwndFrom != self.list {
            return LRESULT(0);
        }
        match h.code {
            LVN_GETDISPINFOW => {
                let d = &mut *(l.0 as *mut NMLVDISPINFOW);
                if d.item.mask.contains(LVIF_TEXT) && d.item.cchTextMax > 0 {
                    let shown = self.shown.borrow();
                    let Some(t) = shown.get(d.item.iItem as usize) else { return LRESULT(0) };
                    let dur;
                    let s = match d.item.iSubItem {
                        0 => &t.title,
                        1 => &t.sub,
                        _ => {
                            dur = self.detail(t);
                            &dur
                        }
                    };
                    let buf = std::slice::from_raw_parts_mut(d.item.pszText.0, d.item.cchTextMax as usize);
                    let mut n = 0;
                    for (o, c) in buf[..d.item.cchTextMax as usize - 1].iter_mut().zip(s.encode_utf16()) {
                        *o = c;
                        n += 1;
                    }
                    buf[n] = 0;
                }
            }
            NM_CUSTOMDRAW => {
                let d = &mut *(l.0 as *mut NMLVCUSTOMDRAW);
                if d.nmcd.dwDrawStage == CDDS_PREPAINT {
                    return LRESULT(CDRF_NOTIFYITEMDRAW as isize);
                }
                if d.nmcd.dwDrawStage == CDDS_ITEMPREPAINT {
                    let shown = self.shown.borrow();
                    let pl = self.pl.borrow();
                    if let (Some(a), Some(b)) = (shown.get(d.nmcd.dwItemSpec), &pl.current) {
                        if Rc::ptr_eq(a, b) {
                            d.clrText = ACCENT;
                        }
                    }
                }
            }
            NM_DBLCLK => {
                let i = (*(l.0 as *const NMITEMACTIVATE)).iItem;
                if i >= 0 {
                    self.play_row(i as usize);
                }
            }
            NM_RCLICK => self.menu(),
            _ => {}
        }
        LRESULT(0)
    }
}

unsafe extern "system" fn wndproc(wnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(a) = app() else { return DefWindowProcW(wnd, msg, w, l) };
    let gen = w.0 as u32;
    let (x, y) = (l.0 as i16 as i32, (l.0 >> 16) as i16 as i32);
    match msg {
        WM_PAINT => a.paint(),
        WM_ERASEBKGND => return LRESULT(1),
        WM_SIZE => a.layout(),
        WM_GETMINMAXINFO => {
            let m = &mut *(l.0 as *mut MINMAXINFO);
            m.ptMinTrackSize = POINT { x: a.px(620), y: a.px(400) };
        }
        WM_SETFOCUS => { let _ = SetFocus(a.list); }
        WM_NOTIFY => return a.notify(l),
        WM_CTLCOLOREDIT => {
            let dc = HDC(w.0 as _);
            SetTextColor(dc, TEXT);
            SetBkColor(dc, BG);
            return LRESULT(a.edit_brush.0 as isize);
        }
        WM_COMMAND if (w.0 >> 16) as u32 == EN_CHANGE => {
            if a.view.get() == LIB {
                a.fill();
            }
        }
        WM_TIMER => {
            if a.playing.get() && !IsIconic(wnd).as_bool() {
                let (cw, h) = a.size();
                let r = RECT { left: 0, top: h - a.px(BOTTOM), right: cw, bottom: h };
                let _ = InvalidateRect(wnd, Some(&r), false);
            }
        }
        WM_LBUTTONDOWN => a.click(a.hit(x, y), x),
        WM_MOUSEMOVE => a.dragging(x),
        WM_LBUTTONUP => {
            let d = a.drag.replace(Hit::None);
            let _ = ReleaseCapture();
            match d {
                Hit::Seek => a.seek(a.drag_pos.get() * a.time().1),
                Hit::Volume => a.save(),
                _ => {}
            }
        }
        WM_CAPTURECHANGED => a.drag.set(Hit::None),
        WM_HOTKEY => match w.0 {
            1 => a.toggle(),
            2 => a.click(Hit::Next, 0),
            _ => a.click(Hit::Prev, 0),
        },
        M_SCAN => {
            let v = Box::from_raw(l.0 as *mut Vec<Track>);
            if gen == SCAN_GEN.load(SeqCst) {
                *a.lib.borrow_mut() = v.into_iter().map(Rc::new).collect();
                let n = a.lib.borrow().len();
                a.say(if n == 0 { "Sin música aquí: elige otra carpeta (arriba a la derecha)".into() } else { format!("{n} canciones") });
                if a.view.get() == LIB {
                    a.fill();
                }
            }
        }
        M_SEARCH => {
            let v = Box::from_raw(l.0 as *mut std::result::Result<Vec<Track>, String>);
            if gen == SEARCH_GEN.load(SeqCst) {
                match *v {
                    Ok(v) => {
                        a.say(format!("{} resultados", v.len()));
                        *a.yt.borrow_mut() = v.into_iter().map(Rc::new).collect();
                        if a.view.get() == YT {
                            a.fill();
                            SendMessageW(a.list, LVM_ENSUREVISIBLE, WPARAM(0), LPARAM(0));
                            let _ = SetFocus(a.list);
                        }
                    }
                    Err(e) => a.say(e),
                }
            }
        }
        M_RESOLVED => {
            let r = Box::from_raw(l.0 as *mut std::result::Result<PathBuf, String>);
            if gen == PLAY_GEN.load(SeqCst) {
                match *r {
                    Ok(p) => a.open(&p.to_string_lossy(), gen),
                    Err(e) => a.failed(&e),
                }
            }
        }
        M_READY if gen == PLAY_GEN.load(SeqCst) => {
            a.loading.set(false);
            a.loaded.set(true);
            a.fails.set(0);
            a.set_volume(a.volume.get());
            if a.playing.get() {
                let _ = a.media.Play();
            }
            a.say("");
            a.preload(gen);
        }
        M_ENDED if gen == PLAY_GEN.load(SeqCst) => a.next(true),
        M_ERROR if gen == PLAY_GEN.load(SeqCst) => {
            let hr = HRESULT(l.0 as i32);
            a.failed(&if hr == MF_E_UNSUPPORTED_BYTESTREAM_TYPE { "formato no compatible".into() } else { hr.message() });
        }
        WM_DESTROY => {
            a.save();
            PLAY_GEN.fetch_add(1, SeqCst);
            let _ = a.media.Shutdown();
            PostQuitMessage(0);
        }
        _ => return DefWindowProcW(wnd, msg, w, l),
    }
    LRESULT(0)
}

/// Activa los controles modernos usando el manifiesto que trae shell32.dll.
unsafe fn visual_styles() {
    let mut dir = [0u16; 260];
    GetSystemDirectoryW(Some(&mut dir));
    let c = ACTCTXW {
        cbSize: std::mem::size_of::<ACTCTXW>() as u32,
        dwFlags: 0x8 | 0x4, // RESOURCE_NAME_VALID | ASSEMBLY_DIRECTORY_VALID
        lpSource: w!("shell32.dll"),
        lpAssemblyDirectory: PCWSTR(dir.as_ptr()),
        lpResourceName: PCWSTR(124 as _),
        ..Default::default()
    };
    if let Ok(h) = CreateActCtxW(&c) {
        let mut cookie = 0;
        let _ = ActivateActCtx(h, &mut cookie);
    }
}

unsafe fn dark_menus() {
    // SetPreferredAppMode (ordinal 135): menús y barras de desplazamiento oscuros.
    if let Ok(m) = LoadLibraryW(w!("uxtheme.dll")) {
        if let Some(f) = GetProcAddress(m, PCSTR(135 as _)) {
            let f: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            f(2);
        }
    }
}

fn main() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
        visual_styles();
        dark_menus();
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let icc = INITCOMMONCONTROLSEX { dwSize: 8, dwICC: ICC_LISTVIEW_CLASSES };
        let _ = InitCommonControlsEx(&icc);
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            hIcon: LoadIconW(inst, PCWSTR(1 as _))?,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: w!("ReproductorRust"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let dpi = GetDpiForSystem() as i32;
        let px = |v: i32| v * dpi / 96;
        let wnd = CreateWindowExW(
            WINDOW_EX_STYLE(0), wc.lpszClassName, w!("Reproductor"), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT, CW_USEDEFAULT, px(860), px(620), None, None, inst, None,
        )?;
        let on = BOOL(1);
        let _ = DwmSetWindowAttribute(wnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &on as *const _ as _, 4);

        let font = |size: i32, weight: i32, name: PCWSTR| {
            CreateFontW(-px(size), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET.0 as u32, 0, 0, CLEARTYPE_QUALITY.0 as u32, 0, name)
        };
        let normal = font(14, 400, w!("Segoe UI"));
        let list = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("SysListView32"), w!("Canciones"),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(LVS_REPORT | LVS_OWNERDATA | LVS_SINGLESEL | LVS_SHOWSELALWAYS | LVS_NOCOLUMNHEADER),
            0, 0, 0, 0, wnd, None, inst, None,
        )?;
        let edit = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("EDIT"), w!(""),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            0, 0, 0, 0, wnd, None, inst, None,
        )?;
        for c in [list, edit] {
            SendMessageW(c, WM_SETFONT, WPARAM(normal.0 as usize), LPARAM(1));
        }
        let _ = SetWindowTheme(list, w!("DarkMode_Explorer"), None);
        SendMessageW(list, LVM_SETEXTENDEDLISTVIEWSTYLE, WPARAM(0), LPARAM((LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as isize));
        SendMessageW(list, LVM_SETBKCOLOR, WPARAM(0), LPARAM(BG.0 as isize));
        SendMessageW(list, LVM_SETTEXTBKCOLOR, WPARAM(0), LPARAM(BG.0 as isize));
        SendMessageW(list, LVM_SETTEXTCOLOR, WPARAM(0), LPARAM(TEXT.0 as isize));
        // Una lista de imágenes vacía fija la altura de las filas.
        let il = ImageList_Create(1, px(30), ILC_COLOR, 0, 0);
        SendMessageW(list, LVM_SETIMAGELIST, WPARAM(LVSIL_SMALL as usize), LPARAM(il.0));
        for i in 0..3 {
            let c = LVCOLUMNW { mask: LVCF_WIDTH, cx: 100, ..Default::default() };
            SendMessageW(list, LVM_INSERTCOLUMNW, WPARAM(i), LPARAM(&c as *const _ as isize));
        }
        SendMessageW(edit, EM_SETCUEBANNER, WPARAM(1), LPARAM(w!("Filtrar mi música").0 as isize));

        let cb: IMFPMediaPlayerCallback = Events(wnd.0 as isize).into();
        let mut media = None;
        MFPCreateMediaPlayer(None, false, MFP_OPTION_NONE, &cb, None, Some(&mut media))?;

        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64);
        let a: &'static App = Box::leak(Box::new(App {
            wnd, list, edit,
            font: normal,
            bold: font(15, 600, w!("Segoe UI")),
            icons: font(17, 400, w!("Segoe MDL2 Assets")),
            big: font(26, 400, w!("Segoe MDL2 Assets")),
            edit_brush: CreateSolidBrush(BG),
            dpi,
            media: media.ok_or_else(Error::from_win32)?,
            view: Cell::new(LIB),
            lib: RefCell::default(),
            yt: RefCell::default(),
            shown: RefCell::default(),
            pl: RefCell::new(Playlist::new(seed)),
            folder: RefCell::new(PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Music")),
            status: RefCell::default(),
            query: RefCell::default(),
            sorts: [Cell::new((Key::Name, false)), Cell::new((Key::Original, false))],
            volume: Cell::new(0.8),
            loading: Cell::new(false),
            loaded: Cell::new(false),
            playing: Cell::new(false),
            fails: Cell::new(0),
            drag: Cell::new(Hit::None),
            drag_pos: Cell::new(0.0),
        }));
        a.load();
        APP.with(|c| { let _ = c.set(a); });
        a.scan();
        a.layout();
        let _ = ShowWindow(wnd, SW_SHOW);
        let _ = SetFocus(list);
        SetTimer(wnd, 1, 500, None);
        // Teclas multimedia del teclado; si otro programa ya las usa, se ignora.
        for (i, k) in [(1, VK_MEDIA_PLAY_PAUSE), (2, VK_MEDIA_NEXT_TRACK), (3, VK_MEDIA_PREV_TRACK)] {
            let _ = RegisterHotKey(wnd, i, MOD_NOREPEAT, k.0 as u32);
        }

        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            if m.message == WM_KEYDOWN && a.key(m.wParam.0 as u16, m.hwnd == edit) {
                continue;
            }
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    Ok(())
}
