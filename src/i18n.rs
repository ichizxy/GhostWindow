//! Installed languages come from the embedded catalogs, never a UI allowlist.
use crate::{Res, runtime};
use rust_i18n::{available_locales, locale, set_locale, t};
use serde::Serialize;
use std::{borrow::Cow, sync::LazyLock};

const FILE: &str = "language.txt";
const DEFAULT: &str = env!("DEFAULT_LOCALE");

#[derive(Serialize)]
pub struct Language {
    pub tag: Cow<'static, str>,
    pub name: Cow<'static, str>,
}

pub static LANGUAGES: LazyLock<Vec<Language>> = LazyLock::new(|| {
    available_locales!()
        .into_iter()
        .map(|tag| Language {
            name: t!("language_name", locale = tag.as_ref()),
            tag,
        })
        .collect()
});

pub fn init() {
    let saved = std::fs::read_to_string(runtime::dir().join(FILE)).unwrap_or_default();
    set_locale(resolve(saved.trim()).unwrap_or(DEFAULT));
}

fn resolve(tag: &str) -> Option<&'static str> {
    LANGUAGES
        .iter()
        .find(|entry| entry.tag.eq_ignore_ascii_case(tag))
        .map(|entry| entry.tag.as_ref())
}

pub fn status() -> serde_json::Value {
    serde_json::json!({"language": &*locale(), "available": &*LANGUAGES})
}

pub fn set(tag: &str) -> Res {
    let tag = resolve(tag).ok_or("invalid_language")?;
    runtime::write_preference(FILE, tag.as_bytes()).map_err(|_| "language_save")?;
    set_locale(tag);
    Ok(())
}
