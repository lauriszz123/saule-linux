use super::*;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn text(s: &str) -> Value {
    Value::Str(s.into())
}

const MORE: &str = "mode dark\naccent 0.48 0.64 0.97\nmotion full\ncontrast increased\n";

/// GLib's own bytes for the same answers.
#[test]
fn the_portal_is_answered_as_glib_writes_it() {
    let look = Look::parse(MORE);
    let all = answer(&settings(&look), SETTINGS, "ReadAll", &[Value::List(vec![text("org.freedesktop.appearance")])]).unwrap();
    assert_eq!(all.signature, "a{sa{sv}}");
    let glib = "a4000000000000001a0000006f72672e667265656465736b746f702e617070656172616e636500007c000000000000000c000000636f6c6f722d736368656d6500017500010000000c000000616363656e742d636f6c6f7200052864646429009f9e9e9e9e9ede3f747474747474e43ffffefefefefeee3f08000000636f6e74726173740001750001000000000000000e000000726564756365642d6d6f74696f6e00017500000000000000";
    assert_eq!(hex(&all.bytes), glib);
    let accent = answer(&settings(&look), SETTINGS, "Read", &[text(APPEARANCE), text("accent-color")]).unwrap();
    assert_eq!(accent.signature, "v");
    assert_eq!(hex(&accent.bytes), "05286464642900009f9e9e9e9e9ede3f747474747474e43ffffefefefefeee3f");
}

#[test]
fn each_choice_is_a_setting_of_the_portals() {
    let said = |of: &str| {
        let own = settings(&Look::parse(of)).swap_remove(0).1;
        <[Said; 4]>::try_from(own).unwrap().map(|said| (said.key, said.bytes[0]))
    };
    let [scheme, _, contrast, motion] = said("mode light\n");
    assert_eq!([scheme, contrast, motion], [("color-scheme", 2), ("contrast", 0), ("reduced-motion", 0)]);
    let [scheme, _, contrast, motion] = said("mode dark\nmotion reduced\ncontrast increased\n");
    assert_eq!([scheme, contrast, motion], [("color-scheme", 1), ("contrast", 1), ("reduced-motion", 1)]);
}

/// What is not known here is refused, so that the portal asks GTK's for it.
#[test]
fn what_is_gtks_to_say_is_left_to_it() {
    let look = Look::default();
    assert_eq!(answer(&settings(&look), SETTINGS, "Read", &[text("org.gnome.desktop.interface"), text("font-name")]), None);
    assert_eq!(answer(&settings(&look), SETTINGS, "Read", &[text(APPEARANCE), text("new-one")]), None);
    let has = |wanted: &[&str]| asked_for(APPEARANCE, &wanted.iter().map(|name| text(name)).collect::<Vec<_>>());
    assert!(has(&[]) && has(&[""]) && has(&["org.gnome.*", "org.freedesktop.*"]) && has(&[APPEARANCE]));
    assert!(!has(&["org.gnome.*"]) && !has(&["org.freedesktop"]));
    // Empty, and still an answer.
    let none = answer(&settings(&look), SETTINGS, "ReadAll", &[Value::List(vec![text("org.kde.*")])]).unwrap();
    assert_eq!(none.bytes, [0; 8]);
}

/// Where no portal is installed GTK 4 asks here for all it draws by, and an
/// app that asks for a file chooser hears that there is none.
#[test]
fn without_a_portal_its_settings_are_answered_and_no_more() {
    let groups = settings(&Look::parse("mode dark\nbuttons none\ntext 1.5\n"));
    let one = |member, group: &str, key: &str| answer(&groups, ASKED, member, &[text(group), text(key)]);
    let layout = one("ReadOne", "org.gnome.desktop.wm.preferences", "button-layout").unwrap();
    assert_eq!(layout.bytes, b"\x01s\0\0\x01\0\0\0:\0");
    let size = one("ReadOne", "org.gnome.desktop.interface", "text-scaling-factor").unwrap();
    assert_eq!(size.bytes, [&b"\x01d\0\0\0\0\0\0"[..], &1.5f64.to_le_bytes()].concat());
    // What GTK would suppose itself asks for no keyboard on the screen.
    let typing = one("ReadOne", "org.gnome.desktop.interface", "gtk-im-module").unwrap();
    assert_eq!(typing.bytes, b"\x01s\0\0\0\0\0\0\0");
    let scheme = one("Read", APPEARANCE, "color-scheme").unwrap();
    assert_eq!(scheme.bytes, b"\x01v\0\x01u\0\0\0\x01\0\0\0");
    let version = |of: &str| answer(&groups, PROPERTIES, "Get", &[text(of), text("version")]);
    assert!(version(ASKED).is_some());
    assert_eq!(version("org.freedesktop.portal.FileChooser"), None);
    assert_eq!(answer(&groups, "org.freedesktop.portal.OpenURI", "ReadAll", &[Value::List(vec![])]), None);
}

/// The portal finds the bridge by two files of the system's.
#[test]
fn the_portal_is_told_to_ask_here_first() {
    let here = include_str!("../../rootfs/usr/share/xdg-desktop-portal/portals/saule.portal");
    assert!(here.contains(&format!("DBusName={NAME}\n")) && here.contains(&format!("Interfaces={SETTINGS};\n")));
    let order = include_str!("../../rootfs/etc/xdg-desktop-portal/saule-portals.conf");
    assert!(order.contains(&format!("\n{SETTINGS}=saule;gtk\n")));
}
