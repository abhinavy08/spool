use spool_core::{Command, Config, ConfigError, FocusMode, Key, KeyCombo, Modifiers};

fn combo(text: &str) -> KeyCombo {
    match text.parse() {
        Ok(c) => c,
        Err(e) => panic!("{text}: {e}"),
    }
}

#[test]
fn defaults_come_from_the_documented_file() {
    let c = Config::default();
    assert_eq!(c.gap, 8.0);
    assert_eq!(c.focus_mode, FocusMode::Edge);
    assert_eq!(c.scroll_modifiers, Some(Modifiers::CTRL | Modifiers::ALT));
    assert_eq!(c.bindings[&combo("ctrl+alt+l")], Command::FocusRight);
    assert_eq!(c.bindings[&combo("ctrl+alt+shift+q")], Command::Quit);
}

#[test]
fn empty_file_is_defaults() {
    assert_eq!(Config::parse(""), Ok(Config::default()));
}

#[test]
fn bindings_merge_over_defaults_and_none_unbinds() {
    let c = Config::parse(
        r#"
        [bindings]
        "super+shift+h" = "focus-left"
        "ctrl+alt+h" = "none"
        "#,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        c.bindings.get(&combo("super+shift+h")),
        Some(&Command::FocusLeft)
    );
    assert_eq!(c.bindings.get(&combo("ctrl+alt+h")), None);
    assert_eq!(
        c.bindings.get(&combo("ctrl+alt+l")),
        Some(&Command::FocusRight)
    );
}

#[test]
fn key_combos_normalise() {
    assert_eq!(combo("Alt + CTRL + H"), combo("ctrl+alt+h"));
    assert_eq!(combo("opt+cmd+esc").to_string(), "alt+super+escape");
    assert_eq!(combo("ctrl+alt+[").key, Key::LeftBracket);
}

#[test]
fn bad_input_names_the_problem() {
    assert_eq!(
        "ctrl+hyper".parse::<KeyCombo>(),
        Err(ConfigError::UnknownKey("hyper".into()))
    );
    assert_eq!(
        "ctrl++".parse::<KeyCombo>(),
        Err(ConfigError::InvalidKeyCombo("ctrl++".into()))
    );
    assert_eq!(
        "fn+h".parse::<KeyCombo>(),
        Err(ConfigError::InvalidKeyCombo("fn+h".into()))
    );
    assert_eq!(
        Config::parse("[bindings]\n\"ctrl+h\" = \"jump\""),
        Err(ConfigError::UnknownCommand("jump".into()))
    );
    assert_eq!(
        Config::parse("default-width = 2"),
        Err(ConfigError::InvalidValue {
            field: "default-width",
            reason: "must be more than 0 and at most 1"
        })
    );
    assert!(matches!(
        Config::parse("gaps = 4"),
        Err(ConfigError::Malformed(_))
    ));
    assert!(matches!(
        Config::parse("focus-mode = \"middle\""),
        Err(ConfigError::Malformed(_))
    ));
}

#[test]
fn scroll_modifiers_can_be_turned_off() {
    assert_eq!(
        Config::parse("scroll-modifiers = \"none\"").map(|c| c.scroll_modifiers),
        Ok(None)
    );
    assert_eq!(
        Config::parse("scroll-modifiers = \"super+shift\"").map(|c| c.scroll_modifiers),
        Ok(Some(Modifiers::SUPER | Modifiers::SHIFT))
    );
}

#[test]
fn new_settings_parse_and_reject_nonsense() {
    let c = Config::parse(
        "new-window = \"end\"\nanimation-ms = 120\ntile-existing = false\n[apps.\"Com.Apple.Terminal\"]\nwidth = 0.25",
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(c.animation_ms, 120);
    assert!(!c.tile_existing);
    assert_eq!(
        c.rule_for("com.apple.terminal").and_then(|r| r.width),
        Some(0.25)
    );
    assert_eq!(
        Config::parse("new-window = \"left\"").map(|_| ()),
        Err(ConfigError::InvalidValue {
            field: "new-window",
            reason: "must be \"after-focused\" or \"end\""
        })
    );
    assert!(matches!(
        Config::parse("[apps.x]\nwidht = 0.5"),
        Err(ConfigError::Malformed(_))
    ));
}

#[test]
fn every_command_round_trips_through_its_name() {
    for command in Command::all() {
        assert_eq!(command.name().parse::<Command>(), Ok(command));
        assert!(!command.description().is_empty());
    }
    assert_eq!(
        "focus-column-10".parse::<Command>(),
        Err(ConfigError::UnknownCommand("focus-column-10".into()))
    );
}

#[test]
fn app_keys_parse_and_clashes_are_explained() {
    let config = Config::parse("[apps.\"com.mitchellh.ghostty\"]\nkey = \"ctrl+alt+g\"\n")
        .unwrap_or_else(|e| unreachable!("valid config: {e}"));
    let g: spool_core::KeyCombo = "ctrl+alt+g".parse().unwrap_or_else(|_| unreachable!());
    assert_eq!(
        config.app_keys.get(&g).map(String::as_str),
        Some("com.mitchellh.ghostty")
    );
    assert!(config.hotkeys().contains(&g));

    // ctrl+alt+t is toggle-float by default.
    let taken = Config::parse("[apps.ghostty]\nkey = \"ctrl+alt+t\"\n");
    let message = taken
        .map(|_| String::new())
        .unwrap_or_else(|e| e.to_string());
    assert!(
        message.contains("toggle-float") && message.contains("\"none\""),
        "{message}"
    );
    // Freeing it first makes it available.
    let freed = Config::parse(
        "[bindings]\n\"ctrl+alt+t\" = \"none\"\n[apps.ghostty]\nkey = \"ctrl+alt+t\"\n",
    );
    assert!(freed.is_ok());

    let twice = Config::parse("[apps.a]\nkey = \"ctrl+alt+g\"\n[apps.b]\nkey = \"ctrl+alt+g\"\n");
    let message = twice
        .map(|_| String::new())
        .unwrap_or_else(|e| e.to_string());
    assert!(message.contains("both a and b"), "{message}");
}

#[test]
fn a_layout_needs_an_app_in_every_column() {
    let config =
        Config::parse("[[layout]]\napp = \"a\"\n[[layout]]\napps = [\"b\", \"c\"]\nwidth = 0.25\n")
            .unwrap_or_else(|e| unreachable!("valid config: {e}"));
    let columns: Vec<(Vec<&str>, Option<f64>)> = config
        .layout
        .iter()
        .map(|c| (c.apps.iter().map(String::as_str).collect(), c.width))
        .collect();
    assert_eq!(columns, [(vec!["a"], None), (vec!["b", "c"], Some(0.25))]);

    let empty = Config::parse("[[layout]]\nwidth = 0.5\n");
    let message = empty
        .map(|_| String::new())
        .unwrap_or_else(|e| e.to_string());
    assert!(message.contains("needs `app"), "{message}");
}
