//! Apps drawn as large as the rest of the screen.

mod wl;
mod x11;

use saule_ipc::Wire;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wl::App;
use x11::Bridge;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};

const RED: u32 = 0xFFFF_0000;

#[test]
fn an_app_is_told_the_scale_and_shown_pixel_for_pixel() {
    let Some(mut bridge) = Bridge::start("scale", (1920, 1080)) else {
        return;
    };
    bridge.desk.scale = 1.5;
    let mut app = App::open(&mut bridge, (300, 200), 0xFFFF_FFFF);
    // One that draws a pixel a point fills its window all the same.
    assert_eq!(bridge.desk.windows[&app.id].frame(), Some((450, 300)));
    assert_eq!(app.client.output_scale, 2);
    let handle = app.queue.handle();
    app.bind::<WpFractionalScaleManagerV1>(1).get_fractional_scale(&app.surface, &handle, ());
    app.until(&mut bridge, "the scale", |app, _| (app.client.scale == Some(180)).then_some(()));
    // Drawn at it: a line one pixel wide stays one.
    let view = app.bind::<WpViewporter>(1).get_viewport(&app.surface, &handle, ());
    view.set_destination(300, 200);
    let mut bytes = 0xFFFF_FFFF_u32.to_le_bytes().repeat(450 * 300);
    bytes[(10 * 450 + 101) * 4..][..4].copy_from_slice(&RED.to_le_bytes());
    app.surface.attach(Some(&app.buffer_of((450, 300), &bytes)), 0, 0);
    app.surface.damage_buffer(0, 0, 450, 300);
    app.surface.commit();
    app.until(&mut bridge, "the frame", |app, bridge| (bridge.desk.windows[&app.id].pixel(101, 10) == RED).then_some(()));
    let window = &bridge.desk.windows[&app.id];
    assert_eq!((window.pixel(100, 10), window.pixel(102, 10)), (0xFFFF_FFFF, 0xFFFF_FFFF));

    // Another chosen in Settings: the same pixels are other points.
    bridge.desk.scale = 1.0;
    bridge.say(app.id, "scale", vec![Wire::Float(1.0)]);
    app.until(&mut bridge, "the new scale", |app, _| {
        (app.client.scale == Some(120) && app.client.told == (450, 300) && app.client.output_scale == 1).then_some(())
    });
}

#[test]
fn an_x11_app_has_the_screens_pixels_and_is_told_how_large_its_text_is() {
    let Some(mut bridge) = Bridge::start("scale-x11", (1920, 1080)) else {
        return;
    };
    bridge.desk.scale = 1.5;
    let (app, _) = x11::App::open(&mut bridge, (300, 200));
    let root = app.x.get_geometry(app.root).unwrap().reply().unwrap();
    assert_eq!((root.width, root.height), (1920, 1080));
    let said = app.x.get_property(false, app.root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, 0, 1024).unwrap().reply().unwrap();
    assert_eq!(String::from_utf8(said.value).unwrap(), "Xft.dpi:\t144\n");
}

#[test]
fn a_screen_turned_is_told_to_apps() {
    let Some(mut bridge) = Bridge::start("turned", (800, 1280)) else {
        return;
    };
    let mut app = wl::App::open(&mut bridge, (800, 1200), 0xFFFF_FFFF);
    assert_eq!(app.client.output_size, (800, 1280));
    for (screen, size) in [((1280, 800), (1280, 720)), ((800, 1280), (800, 1200))] {
        bridge.desk.screen = screen;
        bridge.say(app.id, "configure", vec![saule_ipc::Wire::Int(size.0), saule_ipc::Wire::Int(size.1)]);
        app.until(&mut bridge, "the screen turned", |app, _| {
            (app.client.output_size == (screen.0 as i32, screen.1 as i32) && app.client.told == (size.0 as i32, size.1 as i32)).then_some(())
        });
    }
}
