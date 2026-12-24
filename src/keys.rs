use crate::{Res, runtime::dir};
use rust_i18n::t;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::Input::KeyboardAndMouse::{MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey},
};
pub type Map = BTreeMap<String, String>;
type Bindings = BTreeMap<i32, &'static str>;
pub const NAMES: [&str; 6] = ["show", "hover", "pin", "taskbar", "toolbar", "release"];
pub const HOLD: &str = "hold";
// Single keys are observed, not registered: reserving a bare key globally
// would swallow normal typing, and modifiers are not hotkeys by themselves.
const SPECIAL_KEYS: [(i32, &str); 7] = [
    (4, "MButton"),
    (5, "XButton1"),
    (6, "XButton2"),
    (16, "Shift"),
    (17, "Ctrl"),
    (18, "Alt"),
    (32, "Space"),
];
fn single(id: i32) -> bool {
    (1..=255).contains(&id)
}
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Hover,
    Hold,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Strategy {
    #[default]
    Native,
    Alpha,
}

fn opaque() -> u8 {
    100
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Preferences {
    pub mode: Mode,
    pub hold: String,
    pub hover_ms: u32,
    pub hold_ms: u32,
    #[serde(default)]
    pub reveal_ms: u32,
    #[serde(default)]
    pub margin_px: u8,
    #[serde(default = "opaque")]
    pub opacity: u8,
    #[serde(default)]
    pub strategy: Strategy,
    #[serde(default)]
    pub latch: bool,
    #[serde(default)]
    pub hide_switcher: bool,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            mode: Mode::Hover,
            hold: "Ctrl+Alt+F9".into(),
            hover_ms: 300,
            hold_ms: 0,
            reveal_ms: 0,
            margin_px: 0,
            opacity: 100,
            strategy: Strategy::Native,
            latch: false,
            hide_switcher: false,
        }
    }
}
impl Preferences {
    pub fn validate(&self) -> Res {
        parse(HOLD, &self.hold)?;
        if [self.reveal_ms, self.hover_ms, self.hold_ms]
            .into_iter()
            .any(|ms| ms > 60000)
        {
            return Err(error("invalid_delay", "", "", None));
        }
        crate::check(self.margin_px <= 100, "invalid_margin")?;
        crate::check((10..=100).contains(&self.opacity), "invalid_opacity")
    }

    // Extended rule word: 16 bits reveal, 7 margin, 7 opacity, 1 strategy, 1 latch.
    // Opacity is never zero, so zero still denotes a legacy sender.
    pub fn options(&self) -> u32 {
        self.reveal_ms
            | (u32::from(self.margin_px) << 16)
            | (u32::from(self.opacity) << 23)
            | (u32::from(self.strategy == Strategy::Alpha) << 30)
            | (u32::from(self.latch) << 31)
    }
    pub fn with_options(mut self, word: u32) -> Res<Self> {
        self.reveal_ms = word & 65535;
        self.margin_px = ((word >> 16) & 127) as u8;
        self.opacity = ((word >> 23) & 127) as u8;
        self.strategy = if word & (1 << 30) != 0 {
            Strategy::Alpha
        } else {
            Strategy::Native
        };
        self.latch = word >> 31 != 0;
        self.validate()?;
        Ok(self)
    }
    pub fn packed(&self) -> Res<isize> {
        self.validate()?;
        let key = parse(HOLD, &self.hold)? as isize;
        Ok(self.hover_ms as isize
            | (self.hold_ms as isize) << 16
            | key << 32
            | ((self.mode == Mode::Hold) as isize) << 48
            | (self.hide_switcher as isize) << 49)
    }
    pub fn unpack(bits: isize) -> Res<Self> {
        let p = Self {
            hide_switcher: bits & (1 << 49) != 0,
            mode: if bits & (1 << 48) != 0 {
                Mode::Hold
            } else {
                Mode::Hover
            },
            hold: format(((bits >> 32) & 65535) as i32),
            hover_ms: (bits & 65535) as u32,
            hold_ms: ((bits >> 16) & 65535) as u32,
            ..Self::default()
        };
        crate::check(p.packed()? == bits, "invalid_rule")?;
        Ok(p)
    }
    pub fn edit(&mut self, args: &[String]) -> Res {
        let mut seen = HashSet::new();
        for pair in args {
            let (name, key) = pair.split_once('=').ok_or("usage")?;
            crate::check(!key.contains('=') && seen.insert(name), "usage")?;
            match name {
                "mode" => {
                    self.mode = match key {
                        "hover" => Mode::Hover,
                        "hold" => Mode::Hold,
                        _ => return Err("invalid_mode".into()),
                    }
                }
                "hold" => self.hold = format(parse(HOLD, key)?),
                "hoverMs" => self.hover_ms = delay(key)?,
                "revealMs" => self.reveal_ms = delay(key)?,
                "marginPx" => self.margin_px = key.parse().map_err(|_| "invalid_margin")?,
                "opacity" => self.opacity = key.parse().map_err(|_| "invalid_opacity")?,
                "strategy" => {
                    self.strategy = match key {
                        "native" => Strategy::Native,
                        "alpha" => Strategy::Alpha,
                        _ => return Err("invalid_strategy".into()),
                    }
                }
                "latch" => self.latch = switch(key)?,
                "hideSwitcher" => self.hide_switcher = switch(key)?,
                "holdMs" => self.hold_ms = delay(key)?,
                _ => return Err("usage".into()),
            }
        }
        self.validate()
    }
}
pub fn switch(value: &str) -> Res<bool> {
    match value {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err("usage".into()),
    }
}
pub fn delay(text: &str) -> Res<u32> {
    text.parse()
        .ok()
        .filter(|v| *v <= 60_000)
        .ok_or_else(|| error("invalid_delay", "", "", None))
}
fn confirm_restart_default() -> bool {
    true
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrayMode {
    #[default]
    Normal,
    Transparent,
    Hidden,
}
impl TrayMode {
    pub fn status(self) -> Value {
        json!({"transparentTray":self == Self::Transparent, "hiddenTray":self == Self::Hidden})
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub bindings: Map,
    pub settings: Preferences,
    #[serde(default, rename = "transparentTray")]
    transparent_tray: bool,
    #[serde(default, rename = "hiddenTray")]
    hidden_tray: bool,
    #[serde(default, rename = "freezeEnabled")]
    pub freeze_enabled: bool,
    #[serde(default = "confirm_restart_default", rename = "confirmRestart")]
    pub confirm_restart: bool,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            bindings: defaults(),
            settings: Preferences::default(),
            transparent_tray: false,
            hidden_tray: false,
            freeze_enabled: false,
            confirm_restart: confirm_restart_default(),
        }
    }
}
impl Config {
    pub fn tray(&self) -> TrayMode {
        if self.hidden_tray {
            TrayMode::Hidden
        } else if self.transparent_tray {
            TrayMode::Transparent
        } else {
            TrayMode::Normal
        }
    }
    pub fn set_tray(&mut self, mode: TrayMode) {
        self.transparent_tray = mode == TrayMode::Transparent;
        self.hidden_tray = mode == TrayMode::Hidden;
    }
    fn validate(&self) -> Res<Bindings> {
        let mut ids = validate(&self.bindings)?;
        let s = &self.settings;
        s.validate()?;
        let id = parse(HOLD, &s.hold)?;
        if s.mode == Mode::Hold
            && let Some(other) = ids.insert(id, HOLD)
        {
            return Err(error("hotkey_duplicate", HOLD, &format(id), Some(other)));
        }
        Ok(ids)
    }
    fn normalized(&self, ids: &Bindings) -> Self {
        Self {
            bindings: describe(ids),
            settings: self.settings.clone(),
            transparent_tray: self.transparent_tray,
            hidden_tray: self.hidden_tray,
            freeze_enabled: self.freeze_enabled,
            confirm_restart: self.confirm_restart,
        }
    }
}
pub fn label(name: &str) -> std::borrow::Cow<'static, str> {
    if name == HOLD {
        return t!("hold_key");
    }
    let labels = [
        t!("toggle_window"),
        t!("auto_hide"),
        t!("pin"),
        t!("taskbar"),
        t!("toolbar"),
        t!("release"),
    ];
    NAMES
        .iter()
        .position(|n| *n == name)
        .map_or_else(|| "".into(), |i| labels[i].clone())
}
fn error(code: &str, name: &str, key: &str, other: Option<&str>) -> String {
    json!({"error":code,"action":name,"key":key,"other":other}).to_string()
}
pub fn issue(err: &str) -> Value {
    serde_json::from_str(err).unwrap_or_else(|_| json!({"error":err}))
}
pub fn detail(err: &str) -> String {
    let e = issue(err);
    let get = |field: &str| e[field].as_str().unwrap_or("");
    let reason = match get("error") {
        "hotkey_duplicate" => t!("duplicate", other = label(get("other"))).into_owned(),
        "hotkey_typing" => t!("typing_key").into_owned(),
        "hotkey_reserved" => t!("reserved_key").into_owned(),
        "hotkey_unavailable" => t!("key_busy").into_owned(),
        "hotkey_required" => t!("required").into_owned(),
        "hotkey_invalid" if get("action") == HOLD => t!("hold_hint").into_owned(),
        "hotkey_invalid" => t!("key_hint").into_owned(),
        "hotkey_save" => return t!("save_error").into_owned(),
        "invalid_delay" => return t!("delay_error").into_owned(),
        "invalid_margin" => return t!("margin_error").into_owned(),
        "invalid_opacity" => return t!("opacity_error").into_owned(),
        _ => return t!("config_error").into_owned(),
    };
    t!(
        "key_error",
        action = label(get("action")),
        key = get("key"),
        reason = reason
    )
    .into_owned()
}
pub fn defaults() -> Map {
    NAMES
        .into_iter()
        .zip(["", "", "", "", "Ctrl+Alt+F10", "Ctrl+Alt+F11"])
        .map(|(n, k)| (n.into(), k.into()))
        .collect()
}
pub fn format(id: i32) -> String {
    if id == 0 {
        return String::new();
    }
    if let Some((_, name)) = SPECIAL_KEYS.iter().find(|(vk, _)| *vk == id) {
        return (*name).into();
    }
    let mut s = String::new();
    for (bit, key) in [(512, "Ctrl+"), (256, "Alt+"), (1024, "Shift+")] {
        if id & bit != 0 {
            s.push_str(key)
        }
    }
    let v = id & 255;
    if (112..=123).contains(&v) {
        s += &format!("F{}", v - 111)
    } else {
        s.push(v as u8 as char)
    }
    s
}
pub fn parse(name: &str, raw: &str) -> Res<i32> {
    let bad = |code: &str| error(code, name, raw, None);
    if raw.is_empty() || raw.eq_ignore_ascii_case("none") {
        if matches!(name, "toolbar" | "release" | HOLD) {
            return Err(error("hotkey_required", name, "", None));
        }
        return Ok(0);
    }
    let s = raw.to_ascii_uppercase();
    let mut parts = s.split('+').map(str::trim);
    let key = parts.next_back().unwrap();
    let mut mods = 0;
    for part in parts {
        let bit = match part {
            "ALT" => 1,
            "CTRL" => 2,
            "SHIFT" => 4,
            "WIN" => return Err(bad("hotkey_reserved")),
            _ => return Err(bad("hotkey_invalid")),
        };
        if mods & bit != 0 {
            return Err(bad("hotkey_invalid"));
        }
        mods |= bit;
    }
    if key == "F12"
        || mods & 1 != 0 && matches!(key, "TAB" | "F4")
        || mods == 3 && key == "DELETE"
        || mods != 0 && key == "ESC"
    {
        return Err(bad("hotkey_reserved"));
    }
    if mods == 0
        && name == HOLD
        && let Some((vk, _)) = SPECIAL_KEYS
            .iter()
            .find(|(_, name)| name.eq_ignore_ascii_case(key))
    {
        return Ok(*vk);
    }
    if mods != 0 || name == HOLD {
        if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() {
            if mods == 4 || mods == 2 && "ACVXZYSF".contains(key) {
                return Err(bad("hotkey_typing"));
            }
            return Ok(mods * 256 + i32::from(key.as_bytes()[0]));
        }
        if let Some(n) = key.strip_prefix('F').and_then(|n| n.parse::<i32>().ok())
            && (1..=11).contains(&n)
            && key == format!("F{n}")
        {
            return Ok(mods * 256 + 111 + n);
        }
    }
    Err(bad("hotkey_invalid"))
}
pub fn paste(name: &str, text: &str) -> Res<String> {
    if text.encode_utf16().count() <= 32 {
        match parse(name, text.trim()) {
            Ok(0) => (),
            Ok(id) => return Ok(format(id)),
            Err(e) => return Err(error(issue(&e)["error"].as_str().unwrap(), name, "", None)),
        }
    }
    Err(error("hotkey_invalid", name, "", None))
}
fn validate(map: &Map) -> Res<Bindings> {
    let mut ids = Bindings::new();
    if map.len() != NAMES.len() {
        return Err(config_error());
    }
    for name in NAMES {
        let id = parse(name, map.get(name).ok_or_else(config_error)?)?;
        if id != 0
            && let Some(other) = ids.insert(id, name)
        {
            return Err(error("hotkey_duplicate", name, &format(id), Some(other)));
        }
    }
    Ok(ids)
}
fn describe(ids: &Bindings) -> Map {
    let mut m: Map = NAMES.map(|n| (n.into(), String::new())).into();
    for (&id, &name) in ids {
        if name != HOLD {
            m.insert(name.into(), format(id));
        }
    }
    m
}
fn config_error() -> String {
    error("hotkey_config", "", "", None)
}
fn decode(bytes: &[u8]) -> Res<Config> {
    // Earlier releases stored the six bindings as a flat object.
    let cfg: Config = serde_json::from_slice(bytes)
        .or_else(|_| {
            serde_json::from_slice(bytes).map(|bindings| Config {
                bindings,
                ..Config::default()
            })
        })
        .map_err(|_| config_error())?;
    cfg.validate()
        .map(|ids| cfg.normalized(&ids))
        .map_err(|_| config_error())
}
pub fn load() -> Res<Config> {
    let bytes = match std::fs::read(dir().join("keys.json")) {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(_) => return Err(config_error()),
    };
    decode(&bytes)
}
fn write(map: &Config) -> std::io::Result<()> {
    crate::runtime::write_preference("keys.json", &serde_json::to_vec(map)?)
}
pub fn tray_icon(transparent: Option<bool>) -> Res<TrayMode> {
    let mut cfg = load()?;
    if let Some(on) = transparent {
        cfg.set_tray(if on {
            TrayMode::Transparent
        } else {
            TrayMode::Normal
        });
        write(&cfg).map_err(|_| error("hotkey_save", "", "", None))?;
    }
    Ok(cfg.tray())
}
pub fn configure(args: &[String], settings: bool) -> Res<Config> {
    let mut cfg = if args == ["default"] {
        load().unwrap_or_default()
    } else {
        load()?
    };
    if args == ["default"] {
        if settings {
            cfg.settings = Preferences::default()
        } else {
            cfg.bindings = defaults()
        }
    } else if settings {
        cfg.settings.edit(args)?;
    } else {
        let mut seen = HashSet::new();
        for pair in args {
            let (name, key) = pair.split_once('=').ok_or("usage")?;
            crate::check(!key.contains('=') && seen.insert(name), "usage")?;
            *cfg.bindings.get_mut(name).ok_or("usage")? = key.into();
        }
    }
    Keys::new(std::ptr::null_mut()).apply(&cfg, false, false, true)?;
    load()
}

pub struct Keys {
    hwnd: HWND,
    active: Bindings,
    rules: Vec<i32>,
    borrowed: bool,
}
impl Keys {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            active: Bindings::new(),
            rules: vec![],
            borrowed: false,
        }
    }
    pub fn id(&self, name: &str) -> i32 {
        self.active
            .iter()
            .find_map(|(&id, &n)| (name == n).then_some(id))
            .unwrap_or_default()
    }
    pub fn current(&self) -> Map {
        describe(&self.active)
    }
    pub fn lookup(&self, id: i32) -> Option<&'static str> {
        self.active.get(&id).copied()
    }
    pub fn single_hold(&self) -> bool {
        single(self.id(HOLD))
    }
    pub fn hold_down(&self) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
        // SAFETY: query only the configured chord's current high bits.
        chord_down(self.id(HOLD), |vk| unsafe { GetAsyncKeyState(vk) < 0 })
    }
    // The panel owns the OS registrations, including shared hold chords.
    // Each controller sees only its own key plus the emergency release.
    pub fn view(&self, settings: &Preferences) -> Res<Self> {
        let mut keys = Self::new(self.hwnd);
        keys.borrowed = true;
        keys.active.insert(self.id("release"), "release");
        if settings.mode == Mode::Hold {
            keys.active.insert(parse(HOLD, &settings.hold)?, HOLD);
        }
        Ok(keys)
    }
    pub fn group(&mut self, config: &Config, rules: Vec<i32>) -> Res<Option<String>> {
        let prev = std::mem::replace(&mut self.rules, rules);
        let mut global = config.clone();
        global.settings.mode = Mode::Hover;
        let r = self.apply(&global, true, true, false);
        if r.is_err() {
            self.rules = prev;
        }
        r
    }
    // Without a tray entry the toolbar shortcut must survive the last
    // release. Do not reserve any other global shortcuts in an idle panel.
    pub fn idle_panel(&mut self, config: &Config) -> Res<Option<String>> {
        self.rules.clear();
        let mut ids = Bindings::new();
        if config.tray() == TrayMode::Hidden {
            ids.insert(parse("toolbar", &config.bindings["toolbar"])?, "toolbar");
        }
        self.stage(ids, true, true, |_| Ok(()))
    }
    pub fn apply(
        &mut self,
        config: &Config,
        startup: bool,
        keep: bool,
        save: bool,
    ) -> Res<Option<String>> {
        let mut ids = config.validate()?;
        for &id in &self.rules {
            if let Some(other) = ids.insert(id, HOLD)
                && other != HOLD
            {
                return Err(error("hotkey_duplicate", HOLD, &format(id), Some(other)));
            }
        }
        self.stage(ids, startup, keep, |next| {
            if save {
                write(&config.normalized(next)).map_err(|_| error("hotkey_save", "", "", None))?;
            }
            Ok(())
        })
    }
    fn stage(
        &mut self,
        ids: Bindings,
        startup: bool,
        keep: bool,
        save: impl FnOnce(&Bindings) -> Res,
    ) -> Res<Option<String>> {
        let hwnd = self.hwnd;
        // SAFETY: all registrations are for the calling UI thread or its window.
        transact(
            &mut self.active,
            ids,
            startup,
            keep,
            |id| unsafe {
                RegisterHotKey(hwnd, id, MOD_NOREPEAT | (id as u32 >> 8), id as u32 & 255) != 0
            },
            |id| unsafe {
                UnregisterHotKey(hwnd, id);
            },
            save,
        )
    }
}
fn chord_down(id: i32, down: impl Fn(i32) -> bool) -> bool {
    id != 0
        && down(id & 255)
        && [(1, 18), (2, 17), (4, 16)]
            .into_iter()
            .all(|(bit, vk)| id & (bit << 8) == 0 || down(vk))
}
impl Drop for Keys {
    fn drop(&mut self) {
        if self.borrowed {
            return;
        }
        for &id in self.active.keys().filter(|&&id| !single(id)) {
            // SAFETY: same thread and registration pair used in apply.
            unsafe {
                UnregisterHotKey(self.hwnd, id);
            }
        }
    }
}
// Stage only new chords. Never release the old set before the file commits.
fn transact(
    active: &mut Bindings,
    mut next: Bindings,
    startup: bool,
    keep: bool,
    mut take: impl FnMut(i32) -> bool,
    mut release: impl FnMut(i32),
    save: impl FnOnce(&Bindings) -> Res,
) -> Res<Option<String>> {
    let mut added = Vec::new();
    let mut warning = None;
    let mut failure = None;
    next.retain(|&id, &mut name| {
        if single(id) || active.contains_key(&id) {
            return true;
        }
        if failure.is_some() {
            return false;
        }
        if take(id) {
            added.push(id);
            return true;
        }
        let e = error("hotkey_unavailable", name, &format(id), None);
        if !startup || matches!(name, "release" | HOLD) {
            failure = Some(e)
        } else if warning.is_none() || name == "toolbar" {
            warning = Some(e)
        }
        false
    });
    let result = failure.map_or_else(|| save(&next), Err);
    if keep && result.is_ok() {
        for &id in active.keys() {
            if !single(id) && !next.contains_key(&id) {
                release(id)
            }
        }
        *active = next;
    } else {
        for id in added {
            release(id)
        }
    }
    result.map(|_| warning)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn window_rule_round_trip() {
        for key in ["Alt", "Ctrl+Alt+F9", "Space"] {
            let p = Preferences {
                mode: Mode::Hold,
                hold: key.into(),
                hover_ms: 60000,
                hold_ms: 0,
                ..Preferences::default()
            };
            assert_eq!(Preferences::unpack(p.packed().unwrap()).unwrap(), p);
        }
        assert!(Preferences::unpack(-1).is_err());
    }
    #[test]
    fn extended_options_round_trip_and_reject_out_of_range() {
        let p = Preferences {
            reveal_ms: 60000,
            hold_ms: 60000,
            hover_ms: 60000,
            mode: Mode::Hold,
            hold: "XButton2".into(),
            margin_px: 100,
            opacity: 10,
            strategy: Strategy::Alpha,
            latch: true,
            hide_switcher: true,
        };
        assert_eq!(
            Preferences::unpack(p.packed().unwrap())
                .unwrap()
                .with_options(p.options())
                .unwrap(),
            p
        );
        for invalid in [
            "revealMs=60001",
            "marginPx=101",
            "opacity=0",
            "opacity=101",
            "strategy=other",
            "latch=yes",
            "hideSwitcher=yes",
        ] {
            assert!(Preferences::default().edit(&[invalid.into()]).is_err());
        }
    }
    #[test]
    fn only_hold_accepts_bare_keys() {
        for (key, vk) in [
            ("Alt", 18),
            ("Ctrl", 17),
            ("Shift", 16),
            ("Space", 32),
            ("MButton", 4),
            ("XButton1", 5),
            ("XButton2", 6),
            ("A", 65),
            ("0", 48),
            ("F1", 112),
            ("F11", 122),
        ] {
            assert_eq!(parse(HOLD, &key.to_ascii_lowercase()), Ok(vk));
            assert_eq!(format(vk), key);
            assert_eq!(paste(HOLD, &format!(" {key} ")).unwrap(), key);
            assert!(chord_down(vk, |v| v == vk));
            assert!(!chord_down(vk, |v| v != vk));
            for name in NAMES {
                assert!(parse(name, key).is_err());
            }
        }
        for bad in [
            "Win", "Esc", "F12", "Ctrl+Alt", "Alt+F4", "Ctrl+C", "none", "",
        ] {
            assert!(parse(HOLD, bad).is_err(), "{bad}");
        }
        assert_eq!(parse(HOLD, "Alt+F9").unwrap(), 256 + 120);
    }
    #[test]
    fn single_key_never_reserves_or_releases_system_hotkeys() {
        let initial = Config::default();
        let mut active = initial.validate().unwrap();
        let mut next = initial.clone();
        next.settings.mode = Mode::Hold;
        next.settings.hold = "Alt".into();
        let single = next.validate().unwrap();
        for (desired, ok) in [
            (single.clone(), false),
            (single, true),
            (initial.validate().unwrap(), true),
        ] {
            let result = transact(
                &mut active,
                desired,
                false,
                true,
                |_| panic!("register"),
                |_| panic!("unregister"),
                |_| if ok { Ok(()) } else { Err("save".into()) },
            );
            assert_eq!(result.is_ok(), ok);
            if !ok {
                assert!(!active.contains_key(&18));
            }
        }
        assert_eq!(active, initial.validate().unwrap());
    }
    #[test]
    fn freeze_is_opt_in_and_restart_confirmation_is_independent() {
        let mut old = serde_json::to_value(Config::default()).unwrap();
        assert_eq!(old["freezeEnabled"], false);
        old.as_object_mut().unwrap().remove("freezeEnabled");
        assert_eq!(old["confirmRestart"], true);
        old.as_object_mut().unwrap().remove("confirmRestart");
        let mut cfg = decode(&serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(cfg.confirm_restart);
        assert!(!cfg.freeze_enabled);
        cfg.freeze_enabled = true;
        cfg.confirm_restart = false;
        let saved = decode(&serde_json::to_vec(&cfg).unwrap()).unwrap();
        assert!(saved.freeze_enabled);
        assert!(!saved.confirm_restart);
    }
    #[test]
    fn old_file_preserves_bindings_and_does_not_reserve_hold_key() {
        let mut old = defaults();
        old.insert("show".into(), "Ctrl+Alt+F9".into());
        let mut cfg = decode(&serde_json::to_vec(&old).unwrap()).unwrap();
        assert_eq!(cfg.bindings, old);
        assert!(!cfg.freeze_enabled);
        assert!(cfg.confirm_restart);
        assert_eq!(cfg.settings, Preferences::default());
        cfg.settings.mode = Mode::Hold;
        assert_eq!(issue(&cfg.validate().unwrap_err())["other"], "show");
        cfg.settings.hold = "Ctrl+Shift+F9".into();
        let copy = decode(&serde_json::to_vec(&cfg).unwrap()).unwrap();
        assert_eq!(copy.settings, cfg.settings);
        assert_eq!(copy.bindings, old);
        assert_eq!(delay("0"), Ok(0));
        assert_eq!(delay("60000"), Ok(60000));
        for bad in ["-1", "60001", "abc", ""] {
            assert!(delay(bad).is_err());
        }
    }
    #[test]
    fn releasing_any_chord_member_ends_hold() {
        let id = parse(HOLD, "Ctrl+Alt+F9").unwrap();
        assert!(chord_down(id, |vk| [17, 18, 120].contains(&vk)));
        for up in [17, 18, 120] {
            assert!(!chord_down(id, |vk| vk != up));
        }
        assert!(!chord_down(0, |_| true));
        assert!(parse(HOLD, "none").is_err());
    }
    #[test]
    fn grammar() {
        for (key, code) in [
            ("Ctrl+C", "typing"),
            ("Shift+B", "typing"),
            ("Alt+Tab", "reserved"),
            ("Win+X", "reserved"),
            ("Ctrl+F12", "reserved"),
            ("Ctrl+Ctrl+Q", "invalid"),
            ("none", "required"),
        ] {
            assert_eq!(
                issue(&parse("release", key).unwrap_err())["error"],
                format!("hotkey_{code}")
            );
        }
        assert_eq!(paste("pin", " alt + CTRL + q ").unwrap(), "Ctrl+Alt+Q");
        let mut map = defaults();
        map.insert("hover".into(), map["toolbar"].clone());
        assert_eq!(issue(&validate(&map).unwrap_err())["other"], "hover");
    }
    #[test]
    fn transactional() {
        let old = validate(&defaults()).unwrap();
        let mut active = old.clone();
        let mut next = old.clone();
        next.insert(321, "show");
        next.insert(322, "hover");
        for conflict in [false, true] {
            let mut released = vec![];
            assert!(
                transact(
                    &mut active,
                    next.clone(),
                    false,
                    true,
                    |id| !conflict || id != 322,
                    |id| released.push(id),
                    |_| Err("save".into())
                )
                .is_err()
            );
            assert_eq!(active, old);
            assert_eq!(released, if conflict { vec![321] } else { vec![321, 322] });
        }
        let mut swapped = old.clone();
        for name in swapped.values_mut() {
            *name = if *name == "release" {
                "toolbar"
            } else {
                "release"
            }
        }
        transact(
            &mut active,
            swapped.clone(),
            false,
            true,
            |_| panic!(),
            |_| panic!(),
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(active, swapped);
    }
    #[test]
    fn degraded_startup_requires_release() {
        let mut active = Bindings::new();
        let next = validate(&defaults()).unwrap();
        assert!(
            transact(
                &mut active,
                next.clone(),
                true,
                true,
                |_| false,
                |_| (),
                |_| Ok(())
            )
            .is_err()
        );
        assert!(
            transact(
                &mut active,
                next,
                true,
                true,
                |id| id & 255 == 122,
                |_| (),
                |_| Ok(())
            )
            .unwrap()
            .unwrap()
            .contains("hotkey_unavailable")
        );
        assert_eq!(describe(&active)["toolbar"], "");
    }
}
