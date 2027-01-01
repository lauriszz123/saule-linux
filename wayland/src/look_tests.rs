use super::*;

const DARK: &str = "theme modern\nmode dark\ncorners 8.0\naccent 0.48 0.64 0.97\ntext 1.25\nbuttons left\n";

#[test]
fn a_look_is_read_from_what_the_window_manager_wrote() {
    let look = Look::parse(DARK);
    assert_eq!((look.dark, look.accent, look.text, look.buttons), (true, [122, 163, 247], 1.25, Buttons::Left));
    assert_eq!(look.theme(), "Saule-dark-7aa3f7");
    // A light one's accent is a little deeper; and a window manager from
    // before the buttons were said says nothing of them.
    let light = Look::parse("mode light\naccent 0.48 0.64 0.97\nfont /usr/share/fonts/Ubuntu-R.ttf\n");
    assert_eq!((light.dark, light.accent, light.buttons), (false, [95, 127, 203], Buttons::None));
    assert_eq!(light.font, "/usr/share/fonts/Ubuntu-R.ttf");
    assert_eq!(Look::parse(""), Look::default());
}

#[test]
fn the_accent_is_the_nearest_of_gnomes_nine() {
    // Saule's own twelve (saule-wm's `Presets`).
    for (rgb, name) in [
        ([0.48, 0.64, 0.97], "blue"),
        ([0.52, 0.52, 0.96], "blue"),
        ([0.69, 0.52, 0.96], "purple"),
        ([0.96, 0.49, 0.72], "pink"),
        ([0.96, 0.42, 0.42], "red"),
        ([0.98, 0.64, 0.33], "orange"),
        ([0.98, 0.82, 0.30], "yellow"),
        ([0.45, 0.82, 0.52], "green"),
        ([0.33, 0.76, 0.84], "teal"),
        ([0.62, 0.64, 0.68], "slate"),
    ] {
        assert_eq!(accent_name(rgb.map(|c: f64| (c * 255.0) as u8)), name, "{rgb:?}");
    }
}

#[test]
fn settings_are_put_to_dconf_as_glib_writes_them() {
    // GLib's own bytes for the same change (a `GVariant` of `a{smv}`).
    let ours = changes(&[
        ("/a/color-scheme", Setting::Str("prefer-dark".into())),
        ("/a/text", Setting::Float(1.25)),
    ]);
    let glib = "2f612f636f6c6f722d736368656d65007072656665722d6461726b00007300102f612f7465787400000000000000f43f006400082034";
    assert_eq!(ours.iter().map(|b| format!("{b:02x}")).collect::<String>(), glib);
    // And for one that is on or off.
    let ours = changes(&[("/a/hc", Setting::Bool(true))]);
    assert_eq!(ours.iter().map(|b| format!("{b:02x}")).collect::<String>(), "2f612f686300000001006200060d");
    // Past 255 bytes, where parts end takes two bytes to say.
    let long = changes(&[
        (&format!("/a/{}", "x".repeat(300)), Setting::Str("y".repeat(20))),
        ("/b", Setting::Str("z".into())),
    ]);
    assert_eq!(long.len(), 354);
    assert_eq!(long[long.len() - 6..], [0x00, 0x03, 0x4a, 0x01, 0x5e, 0x01]);
}

#[test]
fn a_settings_file_keeps_what_else_is_in_it() {
    let own = |k: &str, v: &str| (k.to_string(), v.to_string());
    let wanted = vec![
        ("General".to_string(), vec![own("font", "Inter,10"), own("ColorScheme", "Saule")]),
        ("Colors:View".to_string(), vec![own("BackgroundNormal", "1,2,3")]),
    ];
    let have = "[KDE]\nSingleClick=true\n\n[General]\nTerminal=konsole\nfont=Noto,12\n\n[Icons]\nTheme=breeze\n";
    let text = merged(have, &wanted);
    assert_eq!(
        text,
        "[KDE]\nSingleClick=true\n\n[General]\nTerminal=konsole\nfont=Inter,10\nColorScheme=Saule\n\n\
         [Icons]\nTheme=breeze\n\n[Colors:View]\nBackgroundNormal=1,2,3\n"
    );
    assert_eq!(merged(&text, &wanted), text, "written again, it is the same");
    assert_eq!(value_in(&text, "Icons", "Theme").as_deref(), Some("breeze"));
    assert_eq!(value_in(&text, "KDE", "Theme"), None);
}

#[test]
fn flatpaks_apps_are_let_read_the_look_and_keep_what_they_were_let() {
    let list = listed("home;xdg-config/gtk-4.0;", &SHARED);
    assert_eq!(list, "home;xdg-config/gtk-4.0;xdg-data/themes:ro;xdg-config/gtk-3.0:ro;xdg-config/kdeglobals:ro;");
    assert_eq!(listed(&list, &SHARED), list);
}

#[test]
fn a_style_sheet_of_the_persons_own_is_kept_and_an_old_theme_is_not() {
    let at = std::env::temp_dir().join(format!("saule-look-{}", std::process::id()));
    let _ = fs::remove_dir_all(&at);
    let (config, data) = (at.join("config"), at.join("data"));
    fs::create_dir_all(config.join("gtk-4.0")).unwrap();
    fs::create_dir_all(config.join("gtk-3.0")).unwrap();
    fs::write(config.join("gtk-4.0/gtk.css"), "label { color: red; }\n").unwrap();
    fs::write(config.join("gtk-3.0/settings.ini"), "[Settings]\ngtk-theme-name=Mine\n").unwrap();
    fs::create_dir_all(data.join("themes/Mine/gtk-3.0")).unwrap();

    let dark = Look::parse(DARK);
    write(&dark, "Inter", &config, &data, false).unwrap();
    let light = Look::parse("mode light\naccent 0.48 0.64 0.97\n");
    write(&light, "Inter", &config, &data, true).unwrap();
    write(&light, "Inter", &config, &data, true).unwrap();

    let sheet = fs::read_to_string(config.join("gtk-4.0/gtk.css")).unwrap();
    assert_eq!(sheet, "@import url(\"saule.css\");\nlabel { color: red; }\n");
    assert_eq!(fs::read_to_string(config.join("gtk-3.0/settings.ini")).unwrap(), "[Settings]\ngtk-theme-name=Mine\n");
    let mut themes: Vec<String> = fs::read_dir(data.join("themes"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    themes.sort();
    assert_eq!(themes, ["Mine".to_string(), light.theme()]);
    let allowed = fs::read_to_string(data.join("flatpak/overrides/global")).unwrap();
    assert!(allowed.starts_with("[Context]\nfilesystems=xdg-data/themes:ro;"), "{allowed}");
    // Written twice, said once.
    assert_eq!(allowed.matches("[Environment]\nPLASMA_INTEGRATION_USE_PORTAL=1\n").count(), 1, "{allowed}");
    let _ = fs::remove_dir_all(&at);
}

/// GTK 4.20's `gtk.css` and `gtk-dark.css` ask a setting whether to be light
/// or dark; the sheets they choose from are named instead.
#[test]
fn gtk_4_is_given_the_sheet_of_its_shade() {
    let sheet = |look: &str, name: &str| {
        let all = themes(&Look::parse(look));
        let (_, sheet) = all.iter().find(|(path, _)| *path == name).unwrap();
        let first = sheet.lines().next().unwrap();
        first.rsplit_once('/').unwrap().1.trim_end_matches("\");").to_string()
    };
    assert_eq!(sheet("mode dark", "gtk-4.0/gtk.css"), "Default-dark.css");
    assert_eq!(sheet("mode light", "gtk-4.0/gtk.css"), "Default-light.css");
    // For an app that is always dark; and with more contrast, by the names
    // GTK asks for then, before the theme's own name has changed too.
    for (look, dark, more) in [
        ("mode dark", "Default-dark.css", "Default-hc-dark.css"),
        ("mode light", "Default-dark.css", "Default-hc.css"),
        ("mode light\ncontrast increased", "Default-hc-dark.css", "Default-hc.css"),
    ] {
        assert_eq!(sheet(look, "gtk-4.0/gtk-dark.css"), dark, "{look}");
        assert_eq!(sheet(look, "gtk-4.0/gtk-hc.css"), more, "{look}");
        assert_eq!(sheet(look, "gtk-4.0/gtk-hc-dark.css"), "Default-hc-dark.css", "{look}");
    }
}

/// Reduce Motion and Increase Contrast, for every toolkit by what it asks.
#[test]
fn motion_and_contrast_are_told_to_every_toolkit() {
    let has = |look: &Look, path: &str| {
        settings(look, "Inter").into_iter().find(|(name, _)| name.ends_with(path)).map(|(_, value)| value).unwrap()
    };
    let kde_has = |look: &Look, group: &str, key: &str| value_in(&merged("", &kde(look, "Inter")), group, key).unwrap();
    let plain = Look::parse("mode dark\nmotion full\n");
    assert_eq!(has(&plain, "a11y/interface/reduced-motion"), Setting::Str("no-preference".into()));
    assert_eq!(has(&plain, "interface/enable-animations"), Setting::Bool(true));
    assert_eq!(kde_has(&plain, "KDE", "AnimationDurationFactor"), "1");

    let still = Look::parse("mode dark\nmotion reduced\n");
    assert_eq!(has(&still, "a11y/interface/reduced-motion"), Setting::Str("reduce".into()));
    assert_eq!(has(&still, "interface/enable-animations"), Setting::Bool(false));
    assert_eq!(kde_has(&still, "KDE", "AnimationDurationFactor"), "0");
    assert_eq!(still.theme(), plain.theme(), "the same colours");

    for (text, three, four, strong) in [
        ("mode dark", "HighContrast/gtk-contained-inverse.css", "Default/Default-hc-dark.css", "255,255,255"),
        ("mode light", "HighContrast/gtk-contained.css", "Default/Default-hc.css", "0,0,0"),
    ] {
        let plain = Look::parse(text);
        let more = Look::parse(&format!("{text}\ncontrast increased\n"));
        // On, GTK would have GNOME's own light theme for it.
        assert_eq!(has(&more, "a11y/interface/high-contrast"), Setting::Bool(false));
        // Another name, or an open app keeps the theme it has.
        assert_eq!(more.theme(), format!("{}-HighContrast", plain.theme()));
        let first = sheets(&more).map(|sheet| sheet.lines().next().unwrap().to_string());
        assert!(first[0].ends_with(&format!("{three}\");")) && first[1].ends_with(&format!("{four}\");")), "{first:?}");
        assert_eq!(kde_has(&more, "Colors:View", "ForegroundNormal"), strong);
        assert_ne!(kde_has(&more, "Colors:View", "ForegroundInactive"), kde_has(&plain, "Colors:View", "ForegroundInactive"));
    }
}

/// A link keeps its colour where that is strong enough, and never ends up
/// too near the page.
#[test]
fn with_more_contrast_a_link_stands_out_from_its_page() {
    for (dark, page) in [(true, [33, 33, 38]), (false, [255, 255, 255])] {
        for accent in [[122, 163, 247], [250, 209, 77], [20, 20, 60], [245, 107, 107], [128, 128, 128]] {
            let look = Look { dark, accent, contrast: true, ..Look::default() };
            let (a, b) = (luminance(look.link()), luminance(page));
            assert!((a.max(b) + 0.05) / (a.min(b) + 0.05) >= 7.0, "{accent:?} {:?}", look.link());
        }
    }
    assert_eq!(apart([250, 209, 77], true), [250, 209, 77]);
}

#[test]
fn every_colour_of_the_themes_is_filled_in() {
    for text in ["mode dark\ncontrast increased\naccent 0.98 0.82 0.30\n", "mode light\naccent 0.48 0.64 0.97\n"] {
        for (_, sheet) in themes(&Look::parse(text)) {
            for word in ["@accent;", "@accent)", "@accent,", "@deep", "@on", "@link"] {
                assert!(!sheet.contains(word), "{word}");
            }
        }
    }
    // Black on a bright accent, white on a dark one.
    assert_eq!(on([250, 209, 77]), [20, 20, 24]);
    assert_eq!(on([53, 100, 200]), [255, 255, 255]);
}

#[test]
fn a_look_put_in_place_anew_is_heard_of() {
    let at = std::env::temp_dir().join(format!("saule-look-watch-{}", std::process::id()));
    let _ = fs::remove_dir_all(&at);
    fs::create_dir_all(&at).unwrap();
    let file = at.join("saule-look");
    fs::write(&file, "mode dark\n").unwrap();
    let hears = watch(&file).unwrap();
    assert!(!stirred(&hears));
    fs::write(at.join("saule-look.part"), "mode light\n").unwrap();
    fs::rename(at.join("saule-look.part"), &file).unwrap();
    assert!(stirred(&hears));
    assert!(!stirred(&hears), "once");
    let _ = fs::remove_dir_all(&at);
}

// They did nothing there, and were seen: Saule's come with the menu bar.
#[test]
fn a_gtk_4_app_that_fills_the_screen_has_no_buttons_of_its_own_to_see() {
    let sheet = include_str!("look/controls4.css");
    let rule = |of: &str| {
        let line = sheet.lines().find(|line| line.starts_with("window.fullscreen") && line.contains(of));
        line.unwrap_or_else(|| panic!("none for {of}"))
    };
    for of in ["> button:nth-child(n)", "> button > image"] {
        assert!(rule(of).contains("min-width: 0; min-height: 0; margin: 0;"), "{of}");
    }
}

#[test]
fn qt_apps_take_the_icons_drawn_for_the_dark_unless_others_were_chosen() {
    let (dark, light) = (Look::parse(DARK), Look::parse("mode light\n"));
    let set = |look: &Look, have: &str| icons(look, have).map(|(_, keys)| keys[0].1.clone());
    assert_eq!(set(&dark, "").as_deref(), Some("breeze-dark"));
    assert_eq!(set(&light, "[Icons]\nTheme=breeze-dark\n").as_deref(), Some("breeze"));
    assert_eq!(set(&dark, "[Icons]\nTheme=Papirus\n"), None);
}
