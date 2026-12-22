//! Find the current wallpaper and its main colour. Reading the image itself is left to the
//! window (GdkPixbuf); this part only needs its pixels.

use crate::Rgb;
use crate::ctx::Ctx;
use crate::effects::{hsv_to_rgb, rgb_to_hsv};
use std::path::{Path, PathBuf};

const IMAGE_EXT: [&str; 10] = ["png", "jpg", "jpeg", "webp", "bmp", "gif", "tif", "tiff", "avif", "jxl"];

/// Percent-decoding, as in file:// links.
fn unquote(s: &str) -> String {
    let (b, mut out, mut i) = (s.as_bytes(), vec![], 0);
    while i < b.len() {
        let hex = b.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match hex {
            Some(h) if b[i] == b'%' => {
                out.push(h);
                i += 3;
            }
            _ => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn existing(home: &Path, p: &str) -> Option<PathBuf> {
    let p = p.trim().trim_matches(['\'', '"']);
    let plain = p.strip_prefix("file://").unwrap_or(p);
    // the name as written wins; only links and escaped names need decoding
    [plain.to_owned(), unquote(plain)].into_iter().find_map(|p| {
        let path = match p.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(&p),
        };
        (path.is_absolute() && path.is_file()).then_some(path)
    })
}

/// `swww query` / `awww query`: "DP-1: 2560x1440, ..., currently displaying: image: /path/a.jpg"
pub fn from_swww_query(home: &Path, text: &str) -> Option<PathBuf> {
    text.lines().find_map(|l| existing(home, l.split_once("image:")?.1))
}

/// `hyprctl hyprpaper listactive` ("DP-1 = /p.png") or hyprpaper.conf ("wallpaper = DP-1,/p.png").
pub fn from_hyprpaper(home: &Path, text: &str) -> Option<PathBuf> {
    text.lines().find_map(|l| {
        let v = l.split('#').next()?.split_once('=')?.1.trim();
        [v, v.split_once(',').map_or(v, |x| x.1)].iter().find_map(|c| {
            let p = existing(home, c)?;
            let ext = p.extension()?.to_str()?.to_lowercase();
            IMAGE_EXT.contains(&ext.as_str()).then_some(p)
        })
    })
}

/// Asks swww/awww, hyprpaper, GNOME, Cinnamon and Plasma, in that order.
pub fn path(ctx: &Ctx) -> Option<PathBuf> {
    let home = &ctx.home;
    let run = |cmd: &[&str]| ctx.host.which(cmd[0]).and_then(|_| ctx.run(cmd)).unwrap_or_default();
    let conf = ctx.host_conf();
    let read = |f: &str| std::fs::read_to_string(conf.join(f)).unwrap_or_default();
    ["swww", "awww"]
        .iter()
        .find_map(|t| from_swww_query(home, &run(&[t, "query"])))
        .or_else(|| from_hyprpaper(home, &run(&["hyprctl", "hyprpaper", "listactive"])))
        .or_else(|| from_hyprpaper(home, &read("hypr/hyprpaper.conf")))
        .or_else(|| {
            let dark = run(&["gsettings", "get", "org.gnome.desktop.interface", "color-scheme"]).contains("dark");
            let gnome = "org.gnome.desktop.background";
            let mut keys = [(gnome, "picture-uri"), (gnome, "picture-uri-dark")];
            if dark {
                keys.reverse();
            }
            keys.iter()
                .chain(&[("org.cinnamon.desktop.background", "picture-uri")])
                .find_map(|(schema, key)| existing(home, &run(&["gsettings", "get", schema, key])))
        })
        .or_else(|| {
            let kde = read("plasma-org.kde.plasma.desktop-appletsrc");
            existing(home, kde.lines().find_map(|l| l.strip_prefix("Image="))?)
        })
}

/// The main colour of raw RGB(A) bytes: the heaviest hue among reasonably saturated pixels,
/// at full brightness since lights look washed out otherwise. Grey pictures give their average.
pub fn dominant(pixels: &[u8], channels: usize) -> Rgb {
    let (mut buckets, mut total, mut n) = ([[0.0f64; 4]; 24], [0u64; 3], 0u64);
    let mut order = vec![]; // the first hue seen wins a tie
    for p in pixels.chunks_exact(channels) {
        let rgb = [p[0], p[1], p[2]].map(f64::from);
        for (t, c) in total.iter_mut().zip(p) {
            *t += u64::from(*c);
        }
        n += 1;
        let (h, s, v) = rgb_to_hsv(rgb[0] / 255.0, rgb[1] / 255.0, rgb[2] / 255.0);
        if s < 0.25 || v < 0.15 {
            continue;
        }
        let (w, k) = (s * v, (h * 24.0) as usize % 24);
        if !order.contains(&k) {
            order.push(k);
        }
        for (acc, c) in buckets[k].iter_mut().zip(rgb) {
            *acc += c * w;
        }
        buckets[k][3] += w;
    }
    if n == 0 {
        return (255, 255, 255);
    }
    let r8 = |f: f64| f.round_ties_even() as u8;
    let best = order.iter().map(|&k| buckets[k]).reduce(|a, b| if b[3] > a[3] { b } else { a });
    if let Some([r, g, b, w]) = best
        && w > 0.02 * n as f64
    {
        let (h, s, _) = rgb_to_hsv(r / w / 255.0, g / w / 255.0, b / w / 255.0);
        let (r, g, b) = hsv_to_rgb(h, s.max(0.6), 1.0);
        return (r8(r * 255.0), r8(g * 255.0), r8(b * 255.0));
    }
    let [r, g, b] = total.map(|t| r8(t as f64 / n as f64));
    (r, g, b)
}
