//! Guards the locale add-ons for multiplayer: every shipped language
//! table must define the same keys, otherwise a UI label silently renders
//! empty in one language.

const MULTIPLAYER_KEYS: &[&str] = &[
    "NEWorld.main.multiplayer",
    "NEWorld.mp.caption",
    "NEWorld.mp.address_hint",
    "NEWorld.mp.name_hint",
    "NEWorld.mp.join",
    "NEWorld.mp.back",
    "NEWorld.mp.connecting",
    "NEWorld.mp.failed",
    "NEWorld.mp.protocol",
    "NEWorld.mp.hint",
    "NEWorld.mp.you",
    "NEWorld.mp.open",
    "NEWorld.mp.close",
    "NEWorld.mp.hosting",
    "NEWorld.mp.online",
    "NEWorld.mp.disconnected",
    "NEWorld.mp.hosting_line",
    "NEWorld.mp.connected_line",
    "NEWorld.mp.disconnected_line",
    "NEWorld.mp.joined",
    "NEWorld.mp.host_started",
    "NEWorld.mp.host_failed",
];

#[test]
fn every_language_defines_the_multiplayer_keys() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/lang");
    for lang in ["en_US", "zh_CN", "zh_TW"] {
        let path = root.join(format!("{lang}.toml"));
        let text = std::fs::read_to_string(&path).expect("read language file");
        let table: toml::Table = text.parse().expect("parse language file");
        for key in MULTIPLAYER_KEYS {
            let value = table
                .get(*key)
                .unwrap_or_else(|| panic!("{lang} is missing {key}"));
            let value = value.as_str().expect("language value must be a string");
            assert!(
                !value.trim().is_empty(),
                "{lang} has an empty value for {key}"
            );
        }
    }
}
