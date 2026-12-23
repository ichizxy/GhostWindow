//! Explicit application rules. Never infer consent from a title or basename.
use crate::{
    Res, check,
    keys::{self, Preferences},
    runtime,
};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

const FILE: &str = "profiles.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub path: String,
    pub rule: Preferences,
    #[serde(default)]
    pub auto: bool,
}
pub type Profiles = Vec<Profile>;

pub fn find<'a>(profiles: &'a [Profile], path: &str) -> Option<&'a Profile> {
    profiles.iter().find(|p| p.path.eq_ignore_ascii_case(path))
}
fn validate(profiles: &[Profile]) -> Res {
    for (i, p) in profiles.iter().enumerate() {
        let path = Path::new(&p.path);
        check(
            path.is_absolute()
                && path
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("exe"))
                && find(&profiles[..i], &p.path).is_none(),
            "profile_path",
        )?;
        p.rule.validate()?;
    }
    Ok(())
}
pub fn load() -> Res<Profiles> {
    let bytes = match fs::read(runtime::dir().join(FILE)) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err("profile_config".into()),
    };
    let profiles: Profiles = serde_json::from_slice(&bytes).map_err(|_| "profile_config")?;
    validate(&profiles).map_err(|_| "profile_config")?;
    Ok(profiles)
}
pub fn save(profiles: &[Profile]) -> Res {
    validate(profiles)?;
    let bytes = serde_json::to_vec_pretty(profiles).map_err(|_| "profile_save")?;
    runtime::write_preference(FILE, &bytes).map_err(|_| "profile_save".into())
}
pub fn configure(path: &str, args: &[String]) -> Res<Profiles> {
    let mut profiles = load()?;
    let index = profiles
        .iter()
        .position(|p| p.path.eq_ignore_ascii_case(path));
    if args == ["remove"] {
        profiles.remove(index.ok_or("profile_missing")?);
    } else {
        let mut p = match index {
            Some(i) => profiles.remove(i),
            None => Profile {
                path: path.into(),
                auto: false,
                rule: keys::load()?.settings,
            },
        };
        let mut auto = None;
        let mut fields = vec![];
        for s in args {
            if let Some(v) = s.strip_prefix("auto=") {
                check(auto.is_none(), "usage")?;
                auto = Some(keys::switch(v)?);
            } else {
                fields.push(s.clone())
            }
        }
        if let Some(v) = auto {
            p.auto = v
        }
        p.rule.edit(&fields)?;
        profiles.push(p);
    }
    save(&profiles)?;
    Ok(profiles)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_requires_full_path_and_explicit_consent() {
        let p: Profile = serde_json::from_value(
            serde_json::json!({"path":r"C:\Apps\notes.exe","rule":Preferences::default()}),
        )
        .unwrap();
        assert!(!p.auto);
        let profiles = [p.clone()];
        assert!(find(&profiles, r"c:\apps\NOTES.EXE").is_some());
        assert!(find(&profiles, r"D:\Apps\notes.exe").is_none());
        assert!(find(&profiles, "notes.exe").is_none());
        assert!(validate(&[p.clone(), p]).is_err());
    }
}
