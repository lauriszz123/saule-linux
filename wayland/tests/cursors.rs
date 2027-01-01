//! The pointer over an app's window: Saule's own where the app shows one
//! of its theme's, the app's picture where it drew one itself.

mod wl;
mod x11;

use wayland_client::protocol::wl_surface::WlSurface;
use wl::{App, Told};
use x11::Bridge;

/// The app's pointer shown as `bytes`, `size` pixels.
fn point(app: &App, surface: &WlSurface, size: (i32, i32), bytes: &[u8], hot: (i32, i32)) {
    app.client.pointer.as_ref().unwrap().set_cursor(app.client.enter, Some(surface), hot.0, hot.1);
    surface.attach(Some(&app.buffer_of(size, bytes)), 0, 0);
    surface.damage_buffer(0, 0, size.0, size.1);
    surface.commit();
}

/// An app the pointer is over.
fn pointed(bridge: &mut Bridge) -> App {
    let mut app = App::open(bridge, (200, 100), 0xFFFF_FFFF);
    bridge.pointer(app.id, 20, 20);
    app.until(bridge, "the pointer", |app, _| {
        app.client.events.iter().any(|e| matches!(e, Told::Enter(..))).then_some(())
    });
    app
}

fn cursor(app: &mut App, bridge: &mut Bridge, wanted: impl Fn(&str) -> bool) -> String {
    app.until(bridge, "the pointer's look", |app, bridge| {
        Some(bridge.desk.windows[&app.id].cursor.clone()).filter(|c| wanted(c))
    })
}

#[test]
fn a_themes_pointer_is_saules_own() {
    let Some(mut bridge) = Bridge::start("cursor-theme", (1920, 1080)) else {
        return;
    };
    let mut app = pointed(&mut bridge);
    let surface = app.surface();
    let theme = bridge.folder.join("home/.local/share/icons");
    assert!(std::fs::read_to_string(theme.join("default/index.theme")).unwrap().contains("Inherits=Saule"));
    for (name, pointer) in [("xterm", "ibeam"), ("hand2", "pointer"), ("nwse-resize", "resizenwse"), ("left_ptr", "arrow")] {
        let file = std::fs::read(theme.join("Saule/cursors").join(name)).unwrap();
        point(&app, &surface, (24, 24), &file[64..], (0, 0));
        cursor(&mut app, &mut bridge, |c| c == pointer);
    }
    // Hidden with nothing in it, as games do.
    point(&app, &surface, (16, 16), &[0; 16 * 16 * 4], (0, 0));
    cursor(&mut app, &mut bridge, |c| c == "none");
}

#[test]
fn an_apps_own_pointer_is_shown() {
    let Some(mut bridge) = Bridge::start("cursor-own", (1920, 1080)) else {
        return;
    };
    bridge.desk.place = Some([300, 200, 0, 30, 1920, 1080]);
    let mut app = pointed(&mut bridge);
    let surface = app.surface();
    point(&app, &surface, (32, 20), &0xFF00_80FF_u32.to_le_bytes().repeat(32 * 20), (5, 7));
    let said = cursor(&mut app, &mut bridge, |c| c.starts_with("picture:"));
    let id: i64 = said.split(':').nth(1).unwrap().parse().unwrap();
    assert_eq!(said, format!("picture:{id}:5:7"));
    let window = &bridge.desk.windows[&id];
    assert_eq!((window.title.as_str(), window.frame(), window.pixel(31, 19)), ("\tcursor", Some((32, 20)), 0xFF00_80FF));
    assert!(window.glass);
    // The next in the same window.
    point(&app, &surface, (10, 10), &0xFFFF_0000_u32.to_le_bytes().repeat(100), (1, 2));
    cursor(&mut app, &mut bridge, |c| c == format!("picture:{id}:1:2"));
    assert_eq!(bridge.desk.windows[&id].frame(), Some((10, 10)));
}

#[test]
fn an_apps_own_pointer_is_the_arrow_where_none_can_be_shown() {
    let Some(mut bridge) = Bridge::start("cursor-arrow", (1920, 1080)) else {
        return;
    };
    let mut app = pointed(&mut bridge);
    let surface = app.surface();
    point(&app, &surface, (32, 32), &0xFF00_80FF_u32.to_le_bytes().repeat(32 * 32), (5, 7));
    cursor(&mut app, &mut bridge, |c| c == "arrow");
    assert_eq!(bridge.desk.opened, 1);
}
