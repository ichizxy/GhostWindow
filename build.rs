//! Validate translation keys and named arguments before rust-i18n embeds them.
use std::{collections::BTreeMap, fs, path::Path};

const DEFAULT: &str = "zh-CN";

fn catalog(path: &Path) -> BTreeMap<String, Vec<String>> {
    let strings: BTreeMap<String, String> =
        serde_json::from_slice(&fs::read(path).unwrap()).expect("invalid locale JSON");
    assert!(
        strings.contains_key("language_name"),
        "missing language_name in {path:?}"
    );
    strings
        .into_iter()
        .map(|(key, value)| {
            assert!(!value.trim().is_empty(), "empty {key} in {path:?}");
            let mut params = value
                .split("%{")
                .skip(1)
                .map(|s| {
                    let (name, _) = s.split_once('}').expect("unclosed placeholder");
                    name.to_owned()
                })
                .collect::<Vec<_>>();
            params.sort();
            (key, params)
        })
        .collect()
}

fn main() {
    println!("cargo:rerun-if-changed=locales");
    println!("cargo:rustc-env=DEFAULT_LOCALE={DEFAULT}");
    let base = catalog(&Path::new("locales").join(format!("{DEFAULT}.json")));
    for entry in fs::read_dir("locales").unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "json") {
            let other = catalog(&path);
            for key in base.keys().chain(other.keys()) {
                assert_eq!(base.get(key), other.get(key), "check {key} in {path:?}");
            }
        }
    }
}
