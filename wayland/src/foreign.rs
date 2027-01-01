//! Windows named to other apps (`xdg_foreign`), for a dialog that another
//! program shows for an app: the file chooser of the portal over the
//! browser's window.
//!
//! Both versions are offered, and what is named by one is found by the
//! other: GTK, and with it the portal, knows the first alone, KDE the
//! second alone. Smithay has only the second, and with that the portal's
//! dialogs were windows of nobody, with an item of their own in the Dock.

use std::collections::HashMap;

use smithay::reexports::wayland_protocols::xdg::foreign::{zv1, zv2};
use smithay::reexports::wayland_server::backend::{ClientId, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::is_valid_parent;
use smithay::wayland::shell::xdg::XdgToplevelSurfaceData;

use crate::state::State;

#[derive(Default)]
pub struct Foreign {
    /// The windows named, by what they are called.
    named: HashMap<String, WlSurface>,
    /// The dialogs put over one of them: by which object of the dialog's
    /// app, and the name.
    over: Vec<(ObjectId, String, WlSurface)>,
}

/// What an object of the protocol is for: the name of a window.
pub struct Name(String);

impl Foreign {
    pub fn new(dh: &DisplayHandle) -> Foreign {
        dh.create_global::<State, zv1::server::zxdg_exporter_v1::ZxdgExporterV1, ()>(1, ());
        dh.create_global::<State, zv1::server::zxdg_importer_v1::ZxdgImporterV1, ()>(1, ());
        dh.create_global::<State, zv2::server::zxdg_exporter_v2::ZxdgExporterV2, ()>(1, ());
        dh.create_global::<State, zv2::server::zxdg_importer_v2::ZxdgImporterV2, ()>(1, ());
        Foreign::default()
    }
}

/// A name nobody guesses: whoever has it may put a window over the one it
/// is of.
fn name() -> Option<String> {
    let mut bytes = [0u8; 16];
    // SAFETY: a plain system call, given a place of the length it is told.
    let read = unsafe { libc::getrandom(bytes.as_mut_ptr().cast(), bytes.len(), 0) };
    (read == bytes.len() as isize).then(|| bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

impl State {
    fn named(&mut self, surface: WlSurface) -> String {
        let name = name().unwrap_or_default();
        if !name.is_empty() {
            self.asks.foreign.named.insert(name.clone(), surface);
        }
        name
    }

    fn unnamed(&mut self, name: &str) {
        self.asks.foreign.named.remove(name);
        self.let_go(|_, of| of == name);
    }

    /// The dialog `child` put over the window called `name`, by `object`.
    /// False where that cannot be.
    fn put_over(&mut self, object: ObjectId, name: &str, child: WlSurface) -> bool {
        let Some(parent) = self.asks.foreign.named.get(name).filter(|parent| parent.is_alive()).cloned() else {
            return true;
        };
        if !is_valid_parent(&child, &parent) || !set_parent(&child, Some(&parent)) {
            return false;
        }
        self.asks.foreign.over.retain(|(.., shown)| *shown != child && shown.is_alive());
        self.asks.foreign.over.push((object, name.to_string(), child.clone()));
        self.surface_parented(&child);
        true
    }

    /// Those dialogs `gone` picks are over nothing any more.
    fn let_go(&mut self, gone: impl Fn(&ObjectId, &str) -> bool) {
        let over = std::mem::take(&mut self.asks.foreign.over);
        let (gone, stay): (Vec<_>, Vec<_>) = over.into_iter().partition(|(object, name, _)| gone(object, name));
        self.asks.foreign.over = stay;
        for (.., child) in gone.into_iter().filter(|(.., child)| child.is_alive()) {
            set_parent(&child, None);
            self.surface_parented(&child);
        }
    }

    fn surface_parented(&mut self, surface: &WlSurface) {
        let shown = self.xdg.toplevel_surfaces().iter().find(|t| t.wl_surface() == surface).cloned();
        if let Some(toplevel) = shown {
            self.xdg_parented(toplevel);
        }
    }
}

/// False for a surface that is no window.
fn set_parent(child: &WlSurface, parent: Option<&WlSurface>) -> bool {
    with_states(child, |states| {
        let Some(data) = states.data_map.get::<XdgToplevelSurfaceData>() else {
            return false;
        };
        data.lock().unwrap().parent = parent.cloned();
        true
    })
}

/// One version of the protocol: its four objects, and what its two makers'
/// requests are called.
macro_rules! version {
    ($zv:ident, $exporter:ident $Exporter:ident $export:ident, $exported:ident $Exported:ident,
     $importer:ident $Importer:ident $import:ident, $imported:ident $Imported:ident, $wrong:expr) => {
        const _: () = {
            use $zv::server::$exported::{self, $Exported};
            use $zv::server::$exporter::{self, $Exporter};
            use $zv::server::$imported::{self, $Imported};
            use $zv::server::$importer::{self, $Importer};

            impl GlobalDispatch<$Exporter, ()> for State {
                fn bind(_: &mut State, _: &DisplayHandle, _: &Client, new: New<$Exporter>, _: &(), init: &mut DataInit<'_, State>) {
                    init.init(new, ());
                }
            }

            impl GlobalDispatch<$Importer, ()> for State {
                fn bind(_: &mut State, _: &DisplayHandle, _: &Client, new: New<$Importer>, _: &(), init: &mut DataInit<'_, State>) {
                    init.init(new, ());
                }
            }

            impl Dispatch<$Exporter, ()> for State {
                fn request(state: &mut State, _: &Client, _: &$Exporter, request: $exporter::Request, _: &(), _: &DisplayHandle, init: &mut DataInit<'_, State>) {
                    if let $exporter::Request::$export { id, surface } = request {
                        let name = state.named(surface);
                        let exported = init.init(id, Name(name.clone()));
                        exported.handle(name);
                    }
                }
            }

            impl Dispatch<$Exported, Name> for State {
                fn request(_: &mut State, _: &Client, _: &$Exported, _: $exported::Request, _: &Name, _: &DisplayHandle, _: &mut DataInit<'_, State>) {}

                fn destroyed(state: &mut State, _: ClientId, _: &$Exported, name: &Name) {
                    state.unnamed(&name.0);
                }
            }

            impl Dispatch<$Importer, ()> for State {
                fn request(state: &mut State, _: &Client, _: &$Importer, request: $importer::Request, _: &(), _: &DisplayHandle, init: &mut DataInit<'_, State>) {
                    if let $importer::Request::$import { id, handle } = request {
                        let known = state.asks.foreign.named.contains_key(&handle);
                        let imported = init.init(id, Name(handle));
                        if !known {
                            imported.destroyed();
                        }
                    }
                }
            }

            impl Dispatch<$Imported, Name> for State {
                fn request(state: &mut State, _: &Client, imported: &$Imported, request: $imported::Request, name: &Name, _: &DisplayHandle, _: &mut DataInit<'_, State>) {
                    if let $imported::Request::SetParentOf { surface } = request {
                        if !state.put_over(imported.id(), &name.0, surface) {
                            let wrong: fn(&$Imported) = $wrong;
                            wrong(imported);
                        }
                    }
                }

                fn destroyed(state: &mut State, _: ClientId, imported: &$Imported, _: &Name) {
                    let id = imported.id();
                    state.let_go(|object, _| *object == id);
                }
            }
        };
    };
}

// The first version has no error for a surface that is no window.
version!(zv1, zxdg_exporter_v1 ZxdgExporterV1 Export, zxdg_exported_v1 ZxdgExportedV1,
    zxdg_importer_v1 ZxdgImporterV1 Import, zxdg_imported_v1 ZxdgImportedV1, |_| ());
version!(zv2, zxdg_exporter_v2 ZxdgExporterV2 ExportToplevel, zxdg_exported_v2 ZxdgExportedV2,
    zxdg_importer_v2 ZxdgImporterV2 ImportToplevel, zxdg_imported_v2 ZxdgImportedV2,
    |imported| imported.post_error(zv2::server::zxdg_imported_v2::Error::InvalidSurface, "not a window, or one it is over itself"));
