//! DPI and sensitivity maths. A game turns `yaw x sensitivity` degrees per mouse count, so
//! cm/360 = 360 / (yaw x sens x DPI) x 2.54, and converting keeps yaw x sens x DPI constant.
//!
//! Yaw sources: Source engine m_yaw default 0.022; Riot for Valorant 0.07; the usual converters
//! for the rest. Minecraft isn't linear: f = s*0.6 + 0.2, degrees = 1.2 f^3, where the in-game
//! 100 % is s = 0.5. Roblox has no published number; its value is the community's.

const CM_PER_INCH: f64 = 2.54;

pub struct Game {
    pub key: &'static str,
    pub label: &'static str,
    /// Degrees per count at sensitivity 1; None where it needs its own formula.
    yaw: Option<f64>,
    pub percent: bool,
}

const fn game(key: &'static str, label: &'static str, yaw: Option<f64>, percent: bool) -> Game {
    Game { key, label, yaw, percent }
}

pub const GAMES: [Game; 10] = [
    game("cs2", "CS2 / CS:GO", Some(0.022), false),
    game("valorant", "Valorant", Some(0.07), false),
    game("apex", "Apex Legends", Some(0.022), false),
    game("ow2", "Overwatch 2", Some(0.0066), false),
    game("fortnite", "Fortnite", Some(0.005555), true),
    game("r6", "Rainbow Six Siege", Some(0.00572958), false),
    game("roblox", "Roblox (approx.)", Some(0.5), false),
    game("minecraft", "Minecraft Java", None, true),
    game("source", "Quake / Source yaw", Some(0.022), false),
    game("custom", "Custom yaw", None, false),
];

impl Game {
    pub fn custom(&self) -> bool {
        self.key == "custom"
    }

    /// Degrees per mouse count at this in-game sensitivity.
    pub fn degrees(&self, sens: f64, custom_yaw: f64) -> f64 {
        if self.key == "minecraft" {
            return 1.2 * ((sens / 200.0) * 0.6 + 0.2).powi(3);
        }
        self.yaw.unwrap_or(custom_yaw) * sens
    }

    /// The sensitivity that turns `deg` per count.
    pub fn sens_for(&self, deg: f64, custom_yaw: f64) -> f64 {
        if self.key == "minecraft" {
            return ((deg / 1.2).cbrt() - 0.2) / 0.6 * 200.0;
        }
        deg / self.yaw.unwrap_or(custom_yaw)
    }

    /// Infinite at sensitivity 0.
    pub fn cm360(&self, sens: f64, dpi: f64, custom_yaw: f64) -> f64 {
        let d = self.degrees(sens, custom_yaw) * dpi;
        if d <= 0.0 { f64::INFINITY } else { 360.0 / d * CM_PER_INCH }
    }
}

pub fn inches(cm: f64) -> f64 {
    cm / CM_PER_INCH
}

/// (game, DPI, custom yaw)
pub type Setup<'a> = (&'a Game, f64, f64);

/// The sensitivity in `to` with the same cm/360 as `sens` in `from`.
pub fn convert(from: Setup, sens: f64, to: Setup) -> f64 {
    to.0.sens_for(from.0.degrees(sens, from.2) * from.1 / to.1, to.2)
}

/// `f"{v:.4g}"`
pub fn four_digits(v: f64) -> String {
    let sci = format!("{v:.3e}");
    let exp: i32 = sci.split_once('e').and_then(|(_, e)| e.parse().ok()).unwrap_or(0);
    if !(-4..4).contains(&exp) {
        let (m, _) = sci.split_once('e').unwrap_or((&sci, ""));
        let m = if m.contains('.') { m.trim_end_matches('0').trim_end_matches('.') } else { m };
        return format!("{m}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
    }
    let s = format!("{v:.*}", (3 - exp).max(0) as usize);
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').into() } else { s }
}
