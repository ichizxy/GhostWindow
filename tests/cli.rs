//! Exercise the installed layout without opening windows or registering hotkeys.
use serde_json::{Value, json};
use std::{env, fs, path::PathBuf, process::Command, time::SystemTime};

struct Install(PathBuf);

impl Install {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!("Ghost A2 测试-{}-{nonce}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let app = Self(dir);
        fs::create_dir(app.0.join("release")).unwrap();
        fs::copy(env!("CARGO_BIN_EXE_GhostA2"), app.exe()).unwrap();
        app
    }

    fn exe(&self) -> PathBuf {
        self.0.join("release/GhostA2.exe")
    }

    fn query(&self, arg: &str, code: i32) -> Value {
        self.query_args(&[arg], code)
    }

    fn query_args(&self, args: &[&str], code: i32) -> Value {
        let result = Command::new(self.exe())
            .args(args)
            .current_dir(&self.0)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(code), "{result:?}");
        serde_json::from_slice(&result.stdout).unwrap()
    }
}

#[test]
fn catalogs_are_discoverable_and_preserve_the_command_contract() {
    let app = Install::new();
    let state = app.query("--language", 0);
    assert_eq!(state["language"], "zh-CN");
    let help = || app.query_args(&["--help", "--json"], 0);
    let zh = help();
    assert_eq!(zh["version"], env!("CARGO_PKG_VERSION"));
    assert!(!app.0.join("runtime").exists());
    let available = state["available"].as_array().unwrap();
    assert!(available.iter().any(|v| v["tag"] == "en-US"));
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("locales");
    let catalogs: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|file| file.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    assert_eq!(available.len(), catalogs.len());
    // Keep the default suite independent of the session-wide controller lock.
    // The desktop suite exercises --language writes with no controller running.
    let preference = app.0.join("runtime/A2/language.txt");
    fs::create_dir_all(preference.parent().unwrap()).unwrap();
    for path in catalogs {
        let tag = path.file_stem().unwrap().to_str().unwrap();
        let entry = available.iter().find(|v| v["tag"] == tag).unwrap();
        let catalog: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(entry["name"], catalog["language_name"]);
        fs::write(&preference, tag).unwrap();
        assert_eq!(app.query("--language", 0)["language"], tag);
        let info = help();
        assert_eq!(info["commands"][0]["description"], catalog["help_usage"]);
        assert_eq!(info["exitCodes"], zh["exitCodes"]);
        assert_eq!(
            info["commands"].as_array().unwrap().len(),
            zh["commands"].as_array().unwrap().len()
        );
        for (i, cmd) in info["commands"].as_array().unwrap().iter().enumerate() {
            for field in ["usage", "blocking"] {
                assert_eq!(cmd[field], zh["commands"][i][field]);
            }
        }
        assert_eq!(app.query("--status", 0), json!({"pending":false}));
    }
    fs::write(&preference, "missing-locale").unwrap();
    assert_eq!(app.query("--language", 0)["language"], state["language"]);
    assert_eq!(fs::read_to_string(&preference).unwrap(), "missing-locale");
    assert!(!app.0.join("runtime/A2/keys.json").exists());
}

impl Drop for Install {
    fn drop(&mut self) {
        // Only the fresh directory reserved by create_dir above belongs to this test.
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn help_is_discoverable_without_creating_runtime_state() {
    let app = Install::new();
    let run = |args: &[&str]| {
        Command::new(app.exe())
            .args(args)
            .current_dir(&app.0)
            .output()
            .unwrap()
    };
    let human = run(&["-h"]);
    assert!(human.status.success());
    assert_eq!(human.stdout, run(&["--help"]).stdout);
    let text = String::from_utf8(human.stdout).unwrap();
    let machine = run(&["--help", "--json"]);
    assert!(machine.status.success());
    let info: Value = serde_json::from_slice(&machine.stdout).unwrap();
    for c in info["commands"].as_array().unwrap() {
        assert!(text.contains(c["usage"].as_str().unwrap()));
    }
    for action in [
        "--windows",
        "--freeze",
        "--freeze-status",
        "--add",
        "--rule",
        "--profile",
        "--tray-icon",
        "--profiles",
        "--sessions",
        "--release",
        "--recover",
    ] {
        assert!(text.contains(action));
    }
    assert!(!app.0.join("runtime").exists());
    assert_eq!(app.query("--add", 1)["error"], "usage");
    assert_eq!(app.query("--windows-bad", 1)["error"], "usage");
}

#[test]
fn settings_follow_the_executable_not_the_working_directory() {
    let app = Install::new();
    let defaults = json!({"mode":"hover","hold":"Ctrl+Alt+F9","holdMs":0,"hoverMs":300,"revealMs":0,"marginPx":0,"opacity":100,"strategy":"native","latch":false,"hideSwitcher":false});
    assert_eq!(app.query("--settings", 0), defaults);
    let path = app.0.join("runtime/A2/keys.json");
    assert!(!path.exists());
    let mut keys = app.query("--keys", 0)["bindings"].take();
    assert_eq!(keys["release"], "Ctrl+Alt+F11");
    keys["show"] = json!("Ctrl+Alt+H");
    fs::write(&path, keys.to_string()).unwrap();
    assert_eq!(app.query("--keys", 0)["bindings"], keys);
    assert_eq!(app.query("--settings", 0), defaults);

    let settings = json!({"mode":"hold","hold":"Alt","holdMs":125,"hoverMs":0});
    let config = json!({"bindings":keys,"settings":settings}).to_string();
    fs::write(&path, &config).unwrap();
    let mut upgraded = defaults.clone();
    for (key, value) in settings.as_object().unwrap() {
        upgraded[key] = value.clone()
    }
    assert_eq!(app.query("--settings", 0), upgraded);
    assert_eq!(fs::read_to_string(&path).unwrap(), config);
    fs::write(&path, "{").unwrap();
    assert_eq!(app.query("--settings", 1)["error"], "hotkey_config");
    assert_eq!(fs::read_to_string(path).unwrap(), "{");
}

#[test]
fn transparent_tray_is_global_and_default_off() {
    let app = Install::new();
    assert_eq!(app.query("--tray-icon", 0)["hiddenTray"], false);
    let read = || app.query("--tray-icon", 0)["transparentTray"].clone();
    assert_eq!(read(), false);
    let defaults = app.query("--settings", 0);
    app.query_args(&["--tray-icon", "transparent"], 0);
    assert_eq!(read(), true);
    assert_eq!(app.query("--settings", 0), defaults);
    assert_eq!(app.query_args(&["--tray-icon", "off"], 1)["error"], "usage");
    assert_eq!(read(), true);
    app.query_args(&["--tray-icon", "normal"], 0);
    assert_eq!(read(), false);
    // A CLI write cannot silently opt the user into hiding the tray.
    assert_eq!(
        app.query_args(&["--tray-icon", "hidden"], 1)["error"],
        "usage"
    );
    assert_eq!(app.query("--tray-icon", 0)["hiddenTray"], false);
}

#[test]
fn app_rules_persist_independently_and_reject_invalid_edits() {
    let app = Install::new();
    let exe = r"C:\示例\Player.exe";
    let profile = |fields: &[&str], code| {
        let mut args = vec!["--profile", exe];
        args.extend_from_slice(fields);
        app.query_args(&args, code)
    };
    let defaults = app.query("--settings", 0);
    let saved = profile(
        &[
            "revealMs=250",
            "marginPx=6",
            "hold=MButton",
            "strategy=alpha",
            "opacity=65",
            "latch=on",
        ],
        0,
    );
    assert_eq!(saved[0]["auto"], false);
    assert_eq!(saved[0]["rule"]["opacity"], 65);
    assert_eq!(saved[0]["rule"]["hold"], "MButton");
    assert_eq!(profile(&["auto=on"], 0)[0]["auto"], true);
    assert_eq!(profile(&["auto=off"], 0), saved);
    for input in [
        "marginPx=101",
        "opacity=9",
        "revealMs=60001",
        "strategy=bad",
        "auto=yes",
    ] {
        profile(&[input], 1);
        assert_eq!(app.query("--profiles", 0), saved);
    }
    assert_eq!(app.query("--settings", 0), defaults);
    assert_eq!(profile(&["remove"], 0), json!([]));
    let path = app.0.join("runtime/A2/profiles.json");
    fs::write(&path, "{").unwrap();
    assert_eq!(profile(&["auto=on"], 1)["error"], "profile_config");
    assert_eq!(fs::read_to_string(path).unwrap(), "{");
}

#[test]
fn multi_status_never_guesses_a_target_or_discards_bad_records() {
    let app = Install::new();
    assert_eq!(app.query("--sessions", 0), json!([]));
    for id in [91, 23] {
        fs::write(app.0.join(format!("runtime/A2/lease.{id}.json")), "{").unwrap();
    }
    assert_eq!(app.query("--status", 1)["error"], "multiple_sessions");
    let rows = app.query("--sessions", 0);
    assert_eq!(rows[0], json!({"pending":true,"error":"record","token":23}));
    assert_eq!(rows[1]["token"], 91);
}

#[test]
fn status_preserves_unreadable_recovery_records() {
    let app = Install::new();
    let brief = || {
        Command::new(app.exe())
            .args(["--status", "--brief"])
            .output()
            .unwrap()
    };
    let result = brief();
    assert!(result.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap(),
        json!({"pending":false})
    );
    assert_eq!(app.query("--status", 0), json!({"pending":false}));
    let path = app.0.join("runtime/A2/lease.json");
    fs::write(&path, "{").unwrap();
    assert_eq!(brief().status.code(), Some(1));
    assert_eq!(
        app.query("--status", 1),
        json!({"error":"record","pending":true})
    );
    assert_eq!(fs::read_to_string(path).unwrap(), "{");
}

#[test]
fn freeze_review_is_separate_from_queries_and_legacy_commands() {
    let app = Install::new();
    let help = app.query_args(&["--help", "--json"], 0);
    let usage = |flag: &str| {
        help["commands"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["usage"].as_str().unwrap().contains(flag))
            .count()
    };
    assert_eq!(usage("--freeze direct ID"), 2);
    assert_eq!(usage("--freeze job EXE"), 2);
    let state = usage("--freeze state ID");
    assert!(matches!(state, 0 | 2));
    if state == 2 {
        for c in help["commands"].as_array().unwrap() {
            let line = c["usage"].as_str().unwrap();
            if line.contains("--freeze state ID") {
                assert!(line.starts_with("--freeze state ID"));
            }
        }
    }
    let reason = if state == 2 {
        "usage"
    } else {
        "freeze_unsupported"
    };
    assert_eq!(
        app.query_args(&["--freeze", "state", "invalid"], 1)["error"],
        reason
    );
    let exe = app.0.join("not a real app.exe");
    fs::write(&exe, []).unwrap();
    let plan = app.query_args(&["--freeze", "job", exe.to_str().unwrap()], 0);
    assert_eq!(plan["method"], "job");
    assert_eq!(plan["requiresReview"], true);
    assert_eq!(plan["freezeEnabled"], false);
    assert_eq!(
        app.query_args(&["--freeze", "job", exe.to_str().unwrap(), "--review"], 1)["error"],
        "freeze_disabled"
    );
    assert_eq!(plan["target"]["maxMembers"], 1);
    assert_eq!(plan["target"]["includesChildren"], false);
    assert_eq!(plan["target"]["isolatedProfile"], false);
    let chrome = app.0.join("Chrome.EXE");
    fs::write(&chrome, []).unwrap();
    let browser = app.query_args(&["--freeze", "job", chrome.to_str().unwrap()], 0);
    assert_eq!(browser["target"]["isolatedProfile"], true);
    assert_eq!(browser["target"]["includesChildren"], true);
    assert_eq!(browser["target"]["maxMembers"], Value::Null);
    assert_eq!(browser["requiresReview"], true);
    assert!(plan["risk"].is_string() && plan["warning"].is_string());
    for args in [
        &["--freeze", "job", "relative.exe"][..],
        &["--freeze", "unknown", "id"],
        &["--add", "id", "--freeze"],
        &["--freeze", "job", exe.to_str().unwrap(), "--yes"],
    ] {
        assert!(app.query_args(args, 1)["error"].is_string());
    }
    assert_eq!(app.query("--freeze-status", 0), json!([]));
    assert_eq!(app.query("--status", 0), json!({"pending":false}));
    let record = app.0.join("runtime/A2/freeze.91.json");
    fs::write(&record, b"{}").unwrap();
    let error = app.query("--status", 1);
    assert_eq!(error["error"], "freeze_record");
    assert_eq!(error["pending"], true);
    assert!(record.exists());
}
