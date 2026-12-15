//! Which driver each graphics chip gets: what this machine has, what the
//! disk carries for it, and what the person chose for NVIDIA's.

use std::fs;
use std::path::Path;

/// A display controller on the PCI bus.
#[derive(Clone, Debug, PartialEq)]
pub struct Chip {
    /// Its address: `0000:02:00.0`.
    pub address: String,
    pub vendor: u16,
    pub device: u16,
    /// The ids as the kernel matches drivers by them.
    pub modalias: String,
    /// The one the firmware put the screen on.
    pub screen: bool,
    /// A driver has it already (Intel's, built into the kernel).
    pub driven: bool,
}

impl Chip {
    pub fn id(&self) -> String {
        format!("{:04x}:{:04x}", self.vendor, self.device)
    }
}

pub const AMD: u16 = 0x1002;
pub const NVIDIA: u16 = 0x10de;

/// What the person chose for an NVIDIA chip (Settings, Displays).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// NVIDIA's own where it can do as well as nouveau at keeping the
    /// battery: everywhere but a laptop whose chip it cannot power off.
    Automatic,
    Nvidia,
    Open,
}

impl Choice {
    pub fn parse(text: &str) -> Choice {
        match text.trim() {
            "nvidia" => Choice::Nvidia,
            "open" => Choice::Open,
            _ => Choice::Automatic,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Choice::Automatic => "automatic",
            Choice::Nvidia => "nvidia",
            Choice::Open => "open",
        }
    }
}

/// A line of `graphics.list`: the graphics files a chip takes.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub graphics: String,
    /// NVIDIA's driver can power the chip off.
    pub runtime_pm: bool,
}

/// The graphics files `chip` takes, by `graphics.list`: the first line
/// whose ids match, `*` any device of a vendor.
pub fn listed(list: &str, chip: &Chip) -> Option<Listed> {
    let vendor = format!("{:04x}", chip.vendor);
    let device = format!("{:04x}", chip.device);
    list.lines()
        .map(|line| line.split('#').next().unwrap_or(""))
        .find_map(|line| {
            let mut words = line.split_whitespace();
            let (ids, graphics) = (words.next()?, words.next()?);
            let (v, d) = ids.split_once(':')?;
            (v.eq_ignore_ascii_case(&vendor) && (d == "*" || d.eq_ignore_ascii_case(&device))).then(
                || Listed {
                    graphics: graphics.to_string(),
                    runtime_pm: words.any(|word| word == "runtimepm"),
                },
            )
        })
}

/// What a chip is given.
#[derive(Clone, Debug, PartialEq)]
pub enum Driver {
    /// A kernel module of the system's own (nouveau, radeon, amdgpu),
    /// with the graphics files whose firmware it loads, if any.
    Kernel {
        module: String,
        firmware: Option<String>,
    },
    /// NVIDIA's own, from the graphics files of that name.
    Nvidia { graphics: String },
    /// Nothing loaded: it has its driver already, or none is known.
    Nothing,
}

/// What is to be done for one chip, and the graphics files it takes that
/// the disk does not have (to be downloaded).
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub driver: Driver,
    pub wanted: Option<String>,
}

/// The driver for `chip`. `module` is the kernel module its ids name;
/// `listed` its graphics files and `there` whether the disk has them;
/// `laptop` whether another chip has the screen (an Optimus laptop: this
/// one only draws, and is best off when nothing does).
pub fn plan(
    chip: &Chip,
    module: Option<String>,
    listed: Option<&Listed>,
    there: impl Fn(&str) -> bool,
    choice: Choice,
    laptop: bool,
) -> Plan {
    let nothing = Plan {
        driver: Driver::Nothing,
        wanted: None,
    };
    if chip.driven {
        return nothing;
    }
    let missing = |graphics: &str| (!there(graphics)).then(|| graphics.to_string());
    match chip.vendor {
        AMD => {
            let (Some(module), Some(listed)) = (module, listed) else {
                return nothing;
            };
            // Without its firmware an AMD chip does not start: it stays
            // on the firmware's framebuffer until the files are here.
            if !there(&listed.graphics) {
                return Plan {
                    driver: Driver::Nothing,
                    wanted: missing(&listed.graphics),
                };
            }
            Plan {
                driver: Driver::Kernel {
                    module,
                    firmware: Some(listed.graphics.clone()),
                },
                wanted: None,
            }
        }
        NVIDIA => {
            let open = |wanted| Plan {
                driver: match &module {
                    Some(module) => Driver::Kernel {
                        module: module.clone(),
                        firmware: None,
                    },
                    None => Driver::Nothing,
                },
                wanted,
            };
            let Some(listed) = listed else {
                return open(None);
            };
            let own = match choice {
                Choice::Open => false,
                Choice::Nvidia => true,
                Choice::Automatic => !laptop || listed.runtime_pm,
            };
            // NVIDIA's files are fetched only to be used (a hundred
            // megabytes with every update): until they are here, nouveau.
            if !own {
                return open(None);
            }
            match missing(&listed.graphics) {
                None => Plan {
                    driver: Driver::Nvidia {
                        graphics: listed.graphics.clone(),
                    },
                    wanted: None,
                },
                wanted => open(wanted),
            }
        }
        _ => nothing,
    }
}

/// The display controllers in `bus` (`/sys/bus/pci/devices`).
pub fn chips(bus: &Path) -> Vec<Chip> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(bus) else {
        return found;
    };
    for entry in entries.flatten() {
        let folder = entry.path();
        let read = |name: &str| fs::read_to_string(folder.join(name)).unwrap_or_default();
        if !read("class").trim().starts_with("0x03") {
            continue;
        }
        let hex =
            |name: &str| u16::from_str_radix(read(name).trim().trim_start_matches("0x"), 16).ok();
        let (Some(vendor), Some(device)) = (hex("vendor"), hex("device")) else {
            continue;
        };
        found.push(Chip {
            address: entry.file_name().to_string_lossy().into_owned(),
            vendor,
            device,
            modalias: read("modalias").trim().to_string(),
            screen: read("boot_vga").trim() == "1",
            driven: folder.join("driver").exists(),
        });
    }
    found.sort_by(|a, b| a.address.cmp(&b.address));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "\
# vendor:device  graphics  [runtimepm]
1002:*  amd
10de:1e04 nvidia-620 runtimepm
10de:1f91 nvidia-620
10de:139b nvidia-580
";

    fn chip(vendor: u16, device: u16, screen: bool) -> Chip {
        Chip {
            address: "0000:02:00.0".into(),
            vendor,
            device,
            modalias: String::new(),
            screen,
            driven: false,
        }
    }

    fn plan_for(chip: &Chip, module: &str, there: &[&str], choice: Choice, laptop: bool) -> Plan {
        let listed = listed(LIST, chip);
        plan(
            chip,
            Some(module.to_string()),
            listed.as_ref(),
            |name| there.contains(&name),
            choice,
            laptop,
        )
    }

    fn kernel(module: &str, firmware: Option<&str>) -> Driver {
        Driver::Kernel {
            module: module.into(),
            firmware: firmware.map(String::from),
        }
    }

    #[test]
    fn the_list_names_a_chips_files() {
        assert_eq!(
            listed(LIST, &chip(NVIDIA, 0x1E04, true)),
            Some(Listed {
                graphics: "nvidia-620".into(),
                runtime_pm: true
            })
        );
        assert_eq!(
            listed(LIST, &chip(NVIDIA, 0x139B, false)),
            Some(Listed {
                graphics: "nvidia-580".into(),
                runtime_pm: false
            })
        );
        assert_eq!(
            listed(LIST, &chip(AMD, 0x6798, true)).unwrap().graphics,
            "amd"
        );
        // A GeForce GTX 680 (Kepler): NVIDIA's drivers have let it go.
        assert_eq!(listed(LIST, &chip(NVIDIA, 0x1180, true)), None);
        assert_eq!(listed(LIST, &chip(0x8086, 0x191B, true)), None);
    }

    #[test]
    fn an_amd_chip_waits_for_its_firmware() {
        let radeon = chip(AMD, 0x6798, true);
        assert_eq!(
            plan_for(&radeon, "radeon", &["amd"], Choice::Automatic, false),
            Plan {
                driver: kernel("radeon", Some("amd")),
                wanted: None
            }
        );
        assert_eq!(
            plan_for(&radeon, "radeon", &[], Choice::Automatic, false),
            Plan {
                driver: Driver::Nothing,
                wanted: Some("amd".into())
            }
        );
    }

    #[test]
    fn automatic_spares_an_old_laptops_battery() {
        let all = ["nvidia-580", "nvidia-620"];
        // The Inspiron 7559: a GTX 960M beside the Intel chip the screen
        // is on, which NVIDIA's 580 cannot power off: nouveau.
        let maxwell = chip(NVIDIA, 0x139B, false);
        assert_eq!(
            plan_for(&maxwell, "nouveau", &all, Choice::Automatic, true).driver,
            kernel("nouveau", None)
        );
        // The same chip on a desktop, the screen on it: NVIDIA's own.
        assert_eq!(
            plan_for(&maxwell, "nouveau", &all, Choice::Automatic, false).driver,
            Driver::Nvidia {
                graphics: "nvidia-580".into()
            }
        );
        // Chosen in Settings, on the laptop too.
        assert_eq!(
            plan_for(&maxwell, "nouveau", &all, Choice::Nvidia, true).driver,
            Driver::Nvidia {
                graphics: "nvidia-580".into()
            }
        );
        // A laptop's RTX 2060, which NVIDIA's driver powers off.
        let turing = chip(NVIDIA, 0x1E04, false);
        assert_eq!(
            plan_for(&turing, "nouveau", &all, Choice::Automatic, true).driver,
            Driver::Nvidia {
                graphics: "nvidia-620".into()
            }
        );
        assert_eq!(
            plan_for(&turing, "nouveau", &all, Choice::Open, true).driver,
            kernel("nouveau", None)
        );
    }

    #[test]
    fn nvidias_files_are_wanted_only_to_be_used() {
        let fallback = |wanted: Option<&str>| Plan {
            driver: kernel("nouveau", None),
            wanted: wanted.map(String::from),
        };
        // The laptop's chip on nouveau: nothing to fetch.
        let maxwell = chip(NVIDIA, 0x139B, false);
        assert_eq!(
            plan_for(&maxwell, "nouveau", &[], Choice::Automatic, true),
            fallback(None)
        );
        // To be used and not there yet: nouveau meanwhile, the files
        // asked for.
        assert_eq!(
            plan_for(&maxwell, "nouveau", &[], Choice::Nvidia, true),
            fallback(Some("nvidia-580"))
        );
        assert_eq!(
            plan_for(&maxwell, "nouveau", &[], Choice::Automatic, false),
            fallback(Some("nvidia-580"))
        );
        // A Kepler: nouveau, nothing to fetch.
        let kepler = chip(NVIDIA, 0x1180, true);
        assert_eq!(
            plan_for(&kepler, "nouveau", &[], Choice::Nvidia, false),
            Plan {
                driver: kernel("nouveau", None),
                wanted: None
            }
        );
    }

    /// The Inspiron 7559's bus: the Intel chip the screen is on, driven
    /// by the kernel, the GeForce beside it (a 3D controller, no screen),
    /// and its sound, which is no display controller.
    #[test]
    fn chips_are_read_from_the_bus() {
        let bus = std::env::temp_dir().join(format!("saule-bus-{}", std::process::id()));
        let _ = fs::remove_dir_all(&bus);
        let device =
            |address: &str, class: &str, vendor: &str, device: &str, vga: &str, driven: bool| {
                let folder = bus.join(address);
                fs::create_dir_all(&folder).unwrap();
                fs::write(folder.join("class"), format!("{class}\n")).unwrap();
                fs::write(folder.join("vendor"), format!("0x{vendor}\n")).unwrap();
                fs::write(folder.join("device"), format!("0x{device}\n")).unwrap();
                fs::write(folder.join("boot_vga"), format!("{vga}\n")).unwrap();
                let alias = format!(
                    "pci:v0000{}d0000{}sv00001028sd000006E4bc{}sc{}i00\n",
                    vendor.to_uppercase(),
                    device.to_uppercase(),
                    &class[2..4],
                    &class[4..6]
                );
                fs::write(folder.join("modalias"), alias).unwrap();
                if driven {
                    fs::create_dir_all(folder.join("driver")).unwrap();
                }
            };
        device("0000:01:00.0", "0x030200", "10de", "139b", "0", false);
        device("0000:00:02.0", "0x030000", "8086", "191b", "1", true);
        device("0000:00:1f.3", "0x040300", "8086", "a170", "0", true);
        let found = chips(&bus);
        let _ = fs::remove_dir_all(&bus);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].address, "0000:00:02.0");
        assert!(found[0].screen && found[0].driven);
        assert_eq!(found[1].id(), "10de:139b");
        assert!(!found[1].screen && !found[1].driven);
        assert_eq!(
            found[1].modalias,
            "pci:v000010DEd0000139Bsv00001028sd000006E4bc03sc02i00"
        );
        // No bus to read: no chips, not a failure.
        assert!(chips(Path::new("/nowhere/at/all")).is_empty());
    }

    #[test]
    fn a_chip_with_a_driver_is_left_alone() {
        let mut intel = chip(0x8086, 0x191B, true);
        intel.driven = true;
        assert_eq!(
            plan(&intel, None, None, |_| true, Choice::Automatic, false),
            Plan {
                driver: Driver::Nothing,
                wanted: None
            }
        );
    }
}
