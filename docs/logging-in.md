# Logging in

A computer installed with a password starts at a login screen, and asks
for the password again whenever its screen is unlocked: after Lock Screen,
and after sleep. One installed without starts straight to the desktop, and
a password can be set later in Settings.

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
its password file can be replaced.
