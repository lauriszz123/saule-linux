# Logging in

A computer installed with a password starts at a login screen, and asks
for the password again whenever its screen is unlocked: after Lock Screen,
and after the screen went off or it slept (at once, as long after as
Settings, Displays says, or never). A settings file of before those times
with its lock at "Never" is read as never; a tablet and a phone lock
whenever their screen goes off. One installed without starts straight to the
desktop, and a password can be set later in Settings.

The login screen fades in out of the [start screen](booting.md#the-start-screen)
with the password's field ready. The lock screen shows the time, and who
is asked; any key, a click or a tap brings the field, and the key's letter
is the first of the password. Without a password it unlocks at once. A
modifier alone does nothing, the volume, brightness and media keys do what
is on them, and no other key or shortcut does anything while it is locked.
The key that wakes a dark screen or a sleeping computer only wakes it.
Escape, or a minute without a key, goes back to the time. A session that
crashes while it is locked is asked for the password again when it is
back, as at a start.

On a tablet or a phone the time is swiped up, to a number pad or, for a
password with letters, a field and the keyboard. With a keyboard plugged in
any key lifts it, and what is typed is the passcode's.

The number pad shows a ring for each digit of the code, and tries it with the
last one; a wrong one shakes the rings and empties them. Nothing shorter is
ever tried, so wrong tries count, and are waited after, as ever. Where the
number of digits is not known (below), there is an OK to press instead.

There is one person to a computer. Who they are and what is kept of their
password are files in `/data/account`, which is root's:

- `name`, which anyone can read;
- `user`, the short name their account goes by. The image has two
  ordinary accounts: `display`, which the window manager runs as, and
  `user`, the person's, which every app runs as. At each start init
  renames `user` to this (`init/src/person.rs`: the same user and group
  numbers under another name, in `/etc/passwd` and `/etc/group`), so the
  home is `/data/home/ada` and a terminal's prompt says `ada`. A home
  kept under the old name is moved. A system installed when the two were
  one account has one home for both: at its first start under this init
  that home becomes the person's, every file in it, and the window
  manager's settings go to `/data/home/display`. Started from the stick,
  the installer runs as root and *Try It First* as `display`, with its
  apps as `user`: none is on the disk;
- `start`, which only root can read: what the start menu checks the same
  password against (below);
- `digits`, which only root can read: how many digits the password has, where
  it is a code of up to 16 digits and nothing else; never the digits. It is
  written as the password is set, or as one set before is typed right once,
  names the password it belongs to, and goes with it. `saule-system` says the
  number in `/run/saule/system/login`, for the number pad;
- `password`, which only root can. It holds no password but what
  `password/` makes of one: PBKDF2 with HMAC-SHA-256, salted, 60 000
  rounds, as a line that also says how it was made, so the rounds can be
  raised later without old passwords ceasing to be right.

The session can't read that file, so the lock screen can't check a
password itself. It asks `saule-system` (`unlock PASSWORD`), which answers
yes or no in `/run/saule/system/login`. A wrong password costs a wait
before the answer, twice as long for each one in a row, up to eight
seconds. Changing the password goes the same way and takes the old one.

What this keeps out is somebody at the keyboard. The disk is not
encrypted: taken out and read elsewhere, its files are there to read, and
its password file can be replaced. A forgotten one is
reset from the stick: [Repair](installing.md#repair).

## The start menu

Esc as the computer starts shows GRUB's menu, and any entry there starts
with nothing asked. To change one (`e`) or open GRUB's command line (`c`)
GRUB asks for a username, which is the account's short name, and the
password, on a computer that has one (`install/src/menu.rs`).

GRUB checks a password in its own way, PBKDF2 with SHA-512, which can only
be worked out while the password is known: as it is chosen in the
installer, changed in Settings, reset from the stick, or typed right at the
login screen. saule-system keeps it in `account/start`, tied to the
password it was made from, and has `saule-install menu` put it on the
system's partition (`grub/password.cfg`, root's alone to read). It is a
file apart from the configuration the computer starts by: without it, or
with a damaged one, everything starts as it always does. A password
removed takes it away.

**GRUB's keyboard is the American one**, whichever layout is chosen. The
password is typed there by where its characters are on that keyboard: with
a German one Y and Z change places. One with letters an American keyboard
hasn't (ė, ß) can't be typed at all, and then entries can't be changed in
the menu; they still start. A password of plain letters and digits can.
