//! Orden de reproducción: lista activa, cola manual, aleatorio y repetir.
use std::{collections::VecDeque, path::PathBuf, rc::Rc};

pub enum Src {
    File(PathBuf),
    Yt(String),
}

pub struct Track {
    pub title: String,
    pub sub: String,
    pub secs: u32,
    pub size: u64,
    /// Fechas en formato FILETIME de Windows (0 = desconocida).
    pub modified: u64,
    pub added: u64,
    pub src: Src,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Key {
    /// Orden original (relevancia en YouTube).
    Original,
    Name,
    Sub,
    Modified,
    Added,
    Size,
    Kind,
    Duration,
}

impl Key {
    pub const ALL: [Key; 8] =
        [Key::Original, Key::Name, Key::Sub, Key::Modified, Key::Added, Key::Size, Key::Kind, Key::Duration];
}

/// Los empates se resuelven siempre por nombre de la A a la Z.
pub fn sort(v: &mut [Rc<Track>], key: Key, desc: bool) {
    if key == Key::Original {
        if desc {
            v.reverse();
        }
        return;
    }
    v.sort_by_cached_key(|t| t.title.to_lowercase());
    fn by<K: Ord>(v: &mut [Rc<Track>], desc: bool, f: impl Fn(&Track) -> K) {
        if desc {
            v.sort_by_cached_key(|t| std::cmp::Reverse(f(t)));
        } else {
            v.sort_by_cached_key(|t| f(t));
        }
    }
    match key {
        Key::Original => {}
        Key::Name => by(v, desc, |t| t.title.to_lowercase()),
        Key::Sub => by(v, desc, |t| t.sub.to_lowercase()),
        Key::Modified => by(v, desc, |t| t.modified),
        Key::Added => by(v, desc, |t| t.added),
        Key::Size => by(v, desc, |t| t.size),
        Key::Duration => by(v, desc, |t| t.secs),
        Key::Kind => by(v, desc, |t| match &t.src {
            Src::File(p) => p.extension().map(|e| e.to_string_lossy().to_lowercase()),
            Src::Yt(_) => None,
        }),
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Repeat {
    Off,
    All,
    One,
}

pub struct Playlist {
    list: Vec<Rc<Track>>,
    order: Vec<usize>,
    pos: usize,
    pub queue: VecDeque<Rc<Track>>,
    pub current: Option<Rc<Track>>,
    pub shuffle: bool,
    pub repeat: Repeat,
    rng: u64,
}

impl Playlist {
    pub fn new(seed: u64) -> Self {
        Playlist {
            list: vec![],
            order: vec![],
            pos: 0,
            queue: VecDeque::new(),
            current: None,
            shuffle: false,
            repeat: Repeat::Off,
            rng: seed | 1,
        }
    }

    fn rand(&mut self, n: usize) -> usize {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng % n as u64) as usize
    }

    fn mix(&mut self, from: usize) {
        for i in (from + 1..self.order.len()).rev() {
            let j = from + self.rand(i - from + 1);
            self.order.swap(i, j);
        }
    }

    /// Reproduce `list` empezando por `idx`.
    pub fn play_from(&mut self, list: Vec<Rc<Track>>, idx: usize) {
        self.order = (0..list.len()).collect();
        self.pos = idx;
        self.current = list.get(idx).cloned();
        self.list = list;
        if self.shuffle && !self.order.is_empty() {
            self.order.swap(0, idx);
            self.pos = 0;
            self.mix(1);
        }
    }

    pub fn set_shuffle(&mut self, on: bool) {
        self.shuffle = on;
        if self.order.is_empty() {
            return;
        }
        let cur = self.order[self.pos];
        self.order = (0..self.list.len()).collect();
        self.pos = cur;
        if on {
            self.order.swap(0, cur);
            self.pos = 0;
            self.mix(1);
        }
    }

    /// `auto`: la canción terminó sola (respeta "repetir una").
    pub fn next(&mut self, auto: bool) -> Option<Rc<Track>> {
        if auto && self.repeat == Repeat::One && self.current.is_some() {
            return self.current.clone();
        }
        if let Some(t) = self.queue.pop_front() {
            self.current = Some(t);
            return self.current.clone();
        }
        if self.pos + 1 < self.order.len() {
            self.pos += 1;
        } else if self.repeat != Repeat::Off && !self.order.is_empty() {
            self.pos = 0;
            if self.shuffle {
                self.mix(0);
            }
        } else {
            return None;
        }
        self.current = Some(self.list[self.order[self.pos]].clone());
        self.current.clone()
    }

    pub fn prev(&mut self) -> Option<Rc<Track>> {
        if self.order.is_empty() {
            return self.current.clone();
        }
        let base = self.list[self.order[self.pos]].clone();
        // Si suena algo de la cola manual, "anterior" vuelve a la lista.
        let in_list = self.current.as_ref().is_some_and(|c| Rc::ptr_eq(c, &base));
        if in_list {
            if self.pos > 0 {
                self.pos -= 1;
            } else if self.repeat == Repeat::All {
                self.pos = self.order.len() - 1;
            }
        }
        self.current = Some(self.list[self.order[self.pos]].clone());
        self.current.clone()
    }

    /// Lo que viene: primero la cola manual y luego el resto de la lista.
    pub fn upcoming(&self) -> Vec<Rc<Track>> {
        let rest = self.order.iter().skip(self.pos + 1).map(|&i| self.list[i].clone());
        self.queue.iter().cloned().chain(rest).collect()
    }

    /// Salta al elemento `i` de `upcoming()`.
    pub fn jump(&mut self, i: usize) -> Option<Rc<Track>> {
        if i < self.queue.len() {
            self.current = self.queue.remove(i);
        } else {
            let p = self.pos + 1 + i - self.queue.len();
            self.current = Some(self.list[*self.order.get(p)?].clone());
            self.pos = p;
        }
        self.current.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn songs(n: usize) -> Vec<Rc<Track>> {
        (0..n)
            .map(|i| Rc::new(Track { title: i.to_string(), sub: String::new(), secs: 0, size: 0, modified: 0, added: 0, src: Src::Yt(String::new()) }))
            .collect()
    }
    fn t(x: Option<Rc<Track>>) -> Option<usize> {
        x.map(|t| t.title.parse().unwrap())
    }

    #[test]
    fn sequence_and_repeat() {
        let mut p = Playlist::new(7);
        p.play_from(songs(3), 1);
        assert_eq!(t(p.next(true)), Some(2));
        assert_eq!(t(p.next(true)), None);
        p.repeat = Repeat::All;
        assert_eq!(t(p.next(true)), Some(0));
        assert_eq!(t(p.prev()), Some(2));
        p.repeat = Repeat::One;
        assert_eq!(t(p.next(true)), Some(2));
        assert_eq!(t(p.next(false)), Some(0));
    }

    #[test]
    fn shuffle_plays_each_once() {
        let mut p = Playlist::new(99);
        p.shuffle = true;
        p.play_from(songs(50), 20);
        let mut seen = vec![20];
        while let Some(i) = t(p.next(true)) {
            seen.push(i);
        }
        assert_ne!(seen, (0..50).collect::<Vec<_>>());
        seen.sort();
        assert_eq!(seen, (0..50).collect::<Vec<_>>());
    }

    #[test]
    fn shuffle_off_continues_from_current() {
        let mut p = Playlist::new(5);
        p.play_from(songs(10), 4);
        p.set_shuffle(true);
        p.set_shuffle(false);
        assert_eq!(t(p.next(true)), Some(5));
    }

    #[test]
    fn queue_has_priority_then_resumes() {
        let mut p = Playlist::new(5);
        p.play_from(songs(4), 0);
        let extra = songs(10);
        p.queue.push_back(extra[9].clone());
        assert_eq!(p.upcoming().len(), 4);
        assert_eq!(t(p.next(true)), Some(9));
        assert_eq!(t(p.prev()), Some(0));
        p.queue.push_back(extra[8].clone());
        assert_eq!(t(p.jump(2)), Some(2));
        assert_eq!(t(p.jump(0)), Some(8));
        assert_eq!(t(p.next(true)), Some(3));
    }

    #[test]
    fn sorts_by_each_key() {
        let mk = |title: &str, size, modified, ext: &str| {
            Rc::new(Track {
                title: title.into(), sub: String::new(), secs: size as u32, size, modified, added: 10 - modified,
                src: Src::File(format!("x.{ext}").into()),
            })
        };
        let base = vec![mk("b", 3, 1, "mp3"), mk("A", 3, 3, "WAV"), mk("c", 1, 2, "flac")];
        let run = |k, d| {
            let mut v = base.clone();
            sort(&mut v, k, d);
            v.iter().map(|t| t.title.clone()).collect::<String>()
        };
        assert_eq!(run(Key::Original, false), "bAc");
        assert_eq!(run(Key::Name, false), "Abc");
        assert_eq!(run(Key::Name, true), "cbA");
        assert_eq!(run(Key::Size, false), "cAb");
        assert_eq!(run(Key::Size, true), "Abc");
        assert_eq!(run(Key::Modified, true), "Acb");
        assert_eq!(run(Key::Added, true), "bcA");
        assert_eq!(run(Key::Kind, false), "cbA");
        assert_eq!(run(Key::Duration, false), "cAb");
    }

    #[test]
    fn empty_is_safe() {
        let mut p = Playlist::new(1);
        assert!(p.next(true).is_none());
        assert!(p.prev().is_none());
        assert!(p.jump(0).is_none());
        p.set_shuffle(true);
        p.play_from(vec![], 0);
        assert!(p.current.is_none());
    }
}
