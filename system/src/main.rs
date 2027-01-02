//! saule-system — what the session may ask of the machine but not do
//! itself.
//!
//! The session runs as an ordinary account: it can't put the machine to
//! sleep, set the sound card's volume or bring up a network. This runs as
//! root beside it (init starts it and keeps it running) and does those
//! things when asked, and says how each of them stands, for the window
//! manager's bar to show.
//!
//! It is spoken to through files, in `/run/saule/system`:
//!
//!   requests/   a file dropped here is one request, a line of text; it is
//!               read, removed and acted on. Only the session's account
//!               can write here, so only the session can ask
//!   power       how each thing stands, a file each, rewritten as it
//!   sound       changes: a few `name value` lines, read by whoever wants
//!   network     them
//!   display
//!   login
//!   disks
//!   clock
//!   bluetooth
//!   devices     controllers, keyboards, mice, headphones: their batteries
//!   desktop     how much lies in ~/Desktop, and a number that changes
//!               with it (`desktop.rs`)
//!   update
//!   report
//!   apps
//!   permissions
//!
//! Files rather than a socket because a Saule program can read and write
//! them with nothing but `Io`, and because how things stand is then there
//! to be looked at with `cat`.
//!
//! The requests:
//!
//!   sleep                    suspend to memory (`sleep.rs`, with the words
//!                            that may follow: `idle`, `ready`, …)
//!   power lid sleep|lock|nothing   what closing the lid does
//!   power saving on|off      hold the processor to its base speed (no turbo)
//!   power locked on|off      the screen locked: the processor at its slowest
//!   power busy               a finger on the screen: kept up for a moment
//!   power outside on|off     another screen in use as a desktop
//!   volume 0..100            the sound card's volume (`sound.rs`)
//!   mute 0|1
//!   input 0..100             the microphone's level; `input-mute 0|1`
//!   output ID                play through `card:N` or `bt:ADDRESS`
//!   microphone mute ID 0|1   mute an app recording (`microphone.rs`)
//!   brightness 0..100        the screen's backlight (`backlight.rs`)
//!   dim 1..100               how much of it the light has for now
//!   screen on|off            its light on or off (a tablet's power button)
//!   eject DEVICE             let go of a drive that is plugged in
//!                            (`disks.rs`)
//!   clock sync               ask a time server the time now (`clock.rs`)
//!   clock set UNIXTIME       set it by hand
//!   update PATH              install the update in that file (`update.rs`)
//!   report NOTES             write a report of the machine to every drive
//!                            plugged in (`report.rs`)
//!   bluetooth on|off|scan    the radio, and looking for devices
//!   bluetooth pair|connect|disconnect|forget ADDRESS   (`bluetooth.rs`)
//!   unlock PASSWORD          is this the person's password? (`login.rs`)
//!   password OLD<tab>NEW     change it
//!   person NAME              who the machine is for
//!   wifi on|off              the radio (`wifi.rs`)
//!   wifi scan                look for networks again
//!   wifi join SSID[<tab>PASSWORD]
//!   wifi forget SSID
//!   apps install PACKAGE     an app from Ubuntu's archive (`apps.rs`)
//!   apps file PASSWORD<tab>PATH   a downloaded `.deb` or AppImage
//!   apps remove ID           an app installed either way
//!   region LT                the country it is used in (`region.rs`)
//!   permission set APP<tab>WHAT<tab>yes|no   what an app may do
//!                            (`permissions.rs`)
//!   engine                   Web was opened from the stick (`engine.rs`)
//!
//! Usage: saule-system [ACCOUNT]    the session's account (default: display)

mod account;
mod awake;
mod backlight;
mod bluetooth;
mod bluez;
mod clock;
mod desktop;
mod devices;
mod disks;
mod engine;
mod files;
mod form;
mod heat;
mod graphics;
mod login;
mod network;
mod packages;
mod permissions;
mod apps;
mod pace;
mod power;
mod region;
mod report;
mod requests;
mod routes;
mod sleep;
mod sleeplog;
mod sound;
mod store;
mod start_menu;
mod storage;
mod tools;
mod send;
mod update;
mod microphone;
mod motion;
mod watch;
mod wifi;

fn main() {
    let account = std::env::args().nth(1).unwrap_or_else(|| "display".into());
    let owner = account::ids(&account);
    if owner.is_none() {
        eprintln!("saule-system: no account `{account}`: nobody can ask anything");
    }
    // Whose the machine is, when that is another account than the one
    // that asks: the person's, whose apps read and write the drives.
    let name = std::env::args().nth(2);
    let person = name.as_deref().and_then(account::ids);

    if let Err(error) = files::prepare(owner) {
        eprintln!("saule-system: could not make {}: {error}", files::FOLDER);
        std::process::exit(1);
    }

    let sound = sound::start();
    let microphone = microphone::start(sound.clone());
    let backlight = backlight::start();
    let disks = disks::start(person.or(owner));
    let clock = clock::start();
    let bluetooth = bluetooth::start(sound.clone());
    let graphics = graphics::start();
    let update = update::start(graphics.clone());
    let packages = packages::start();
    let apps = apps::start();
    let store = store::start();
    let storage = storage::start();
    // The command-line tools the system comes with, where some are missing.
    tools::start();
    region::start();
    permissions::start();
    let mut report = report::start();
    let mut login = login::start();
    let wifi = wifi::start();
    network::start(wifi.clone());
    sleeplog::start();
    power::start();
    power::watch_lid();
    power::watch_supply();
    form::watch();
    motion::watch();
    watch::start();
    devices::start();
    if let Some((name, ids)) = name.zip(person) {
        desktop::start(name, ids);
    }

    requests::serve(|request| {
        let (word, rest) = request.split_once(' ').unwrap_or((request, ""));
        match word {
            "sleep" => sleep::ask(rest),
            "power" => power::ask(rest),
            "volume" | "mute" | "input" | "input-mute" | "output" | "record-sound" => sound.ask(word, rest),
            "brightness" => backlight.ask(rest),
            "dim" => backlight.dim(rest),
            "screen" => {
                pace::screen(rest);
                backlight.screen(rest);
            }
            "eject" | "mount" | "erase" => disks.ask(word, rest),
            "clock" => clock.ask(rest),
            "bluetooth" => bluetooth.ask(rest),
            "update" => update.ask(rest),
            "graphics" => graphics.ask(rest),
            "microphone" => microphone.ask(rest),
            "packages" => packages.ask(rest),
            "store" => store.ask(rest),
            "storage" => storage.ask(),
            // A package from a file can put anything anywhere, as root:
            // the person's password first, as a Mac asks for it.
            "apps" => match rest.strip_prefix("file ") {
                Some(given) => {
                    let (password, path) = given.split_once('\t').unwrap_or(("", given));
                    if login.allows(password) {
                        apps.ask(&format!("file {path}"));
                    } else {
                        apps.refuse();
                    }
                }
                None => apps.ask(rest),
            },
            "report" => report.ask(rest),
            "unlock" | "password" | "person" => login.ask(word, rest),
            "wifi" => wifi.ask(rest),
            "region" => region::ask(rest),
            "permission" => permissions::ask(rest),
            "engine" => engine::wanted(),
            _ => eprintln!("saule-system: unknown request `{word}`"),
        }
    });
}
